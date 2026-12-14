//! The per-frame pipeline: timing, simulation, input dispatch, drawing and SFX.

use std::time::Instant;

use notmacro_engine::prelude::{sfx, Engine, KeyCode, Vec2};
use notmacro_game::world::UnitKind;
use notmacro_game::world::{BuildEvent, GameEvent, GameOutcome, PlayerCommand};

use super::input::{self, FrameInput};
use super::screen::Screen;
use super::state::{finish_recording, push_command, queue_hotkey, start_replay, AppState, TILE};
use super::{hud, overlays, persistence_ui, render};

fn event_sfx(event: &GameEvent) -> (u8, f32, f32) {
    match *event {
        // Infantry zaps, tanks/bursts; other shooters fall back to a burst.
        GameEvent::Shoot { x, y, kind } => {
            let id = if kind == 0 { sfx::ZAP } else { sfx::BURST };
            (id, x, y)
        }
        GameEvent::Explosion { x, y } => (sfx::IMPACT, x, y),
        GameEvent::Select { x, y } => (sfx::BLIP, x, y),
        GameEvent::UnitDied { x, y } => (sfx::FALLING, x, y),
    }
}

pub(super) fn frame(engine: &mut Engine, state: &mut AppState) {
    // 1. Frame delta.
    let now = Instant::now();
    let dt = now.duration_since(state.last_frame).as_secs_f64();
    let dtf = dt as f32;
    state.last_frame = now;

    // Smoothed FPS, refreshed twice a second.
    state.fps_accum += dtf;
    state.fps_frames += 1;
    if state.fps_accum >= 0.5 {
        state.fps = state.fps_frames as f32 / state.fps_accum;
        state.fps_accum = 0.0;
        state.fps_frames = 0;
    }

    // 2. Viewport.
    let size = engine.context.window().inner_size();
    let w = size.width as f32;
    let h = size.height as f32;
    state.renderer.set_viewport(w, h);

    // 3. Input snapshot.
    let input: FrameInput = input::read_input(engine);
    let focused = engine.context.input().focused;
    let wheel = std::mem::take(&mut engine.scroll);
    let clicked = input.left && !state.prev_left;
    let mouse = Vec2::new(input.mouse_x, input.mouse_y);

    // 4. Screen transitions. Escape is the pause key during play, exits a
    //    replay, and P mirrors the pause toggle.
    let escape = input::just_pressed(&input, &state.prev_keys, KeyCode::Escape);
    let toggle_pause = escape || input::just_pressed(&input, &state.prev_keys, KeyCode::KeyP);
    if toggle_pause {
        state.screen = match state.screen {
            Screen::Playing => Screen::Paused,
            Screen::Paused => Screen::Playing,
            Screen::Replay => Screen::GameOver(state.game.outcome()),
            other => other,
        };
        state.drag_start = None;
    }

    // 5. Deterministic simulation: play, or replay a recorded command log.
    //    Advancing is paused while the window is unfocused.
    if focused {
        match state.screen {
            Screen::Playing => {
                // One checksum per simulation tick, not one per rendered frame:
                // a frame that catches up N ticks records N entries in order.
                state.game.advance_with_after_tick(
                    dt,
                    |_| Vec::new(),
                    |game| {
                        let tick = game.sim().tick;
                        let checksum = game.checksum();
                        if let Some(recorder) = state.recorder.as_mut() {
                            recorder.record_checksum(tick, checksum);
                        }
                    },
                );
                let outcome = state.game.outcome();
                if outcome != GameOutcome::Ongoing {
                    finish_recording(state);
                    state.screen = Screen::GameOver(outcome);
                    state.drag_start = None;
                }
            }
            Screen::Replay => {
                if let Some(player) = state.playback.as_mut() {
                    state.game.advance_with(dt, |tick| {
                        player
                            .commands_for_tick(tick)
                            .into_iter()
                            .filter_map(|bytes| PlayerCommand::from_bytes(&bytes).ok())
                            .collect()
                    });
                }
                if state.game.outcome() != GameOutcome::Ongoing {
                    state.screen = Screen::GameOver(state.game.outcome());
                    state.playback = None;
                    state.drag_start = None;
                }
            }
            _ => {}
        }
    }

    // 5b. Presentation animations follow the simulation tick (one update per
    //     elapsed tick), never the wall clock, so replays look identical.
    state.presentation.sync(state.game.sim().tick);

    // 5c. Presentation events are drained once and shared by particles and
    //     audio below. Particles are cosmetic: they use the frame delta and a
    //     presentation RNG, never the simulation clock or RNG.
    let events = state.game.drain_events();
    let build_events = state.game.drain_build_events();
    if state.particles_enabled {
        render::spawn_event_particles(&mut state.particles, &events);
        render::spawn_build_particles(&mut state.particles, &build_events);
    }
    state.particles.update(dtf);

    // 6. Camera pan / zoom (world interaction is disabled off-screen).
    if state.screen.is_playing() {
        input::update_camera(state, &input, wheel, dtf, Vec2::new(w, h));
    } else {
        // Keep the smoothing target with the camera so resuming does not jump.
        state.camera_target = state.camera.position();
        state.renderer.set_camera(state.camera);
    }

    // 7. Input edges: selection, move orders and production hotkeys.
    let cursor_world = state
        .camera
        .screen_to_world(input.mouse_x, input.mouse_y, w, h);
    if state.screen.is_playing() {
        for command in input::handle_pointer(state, &input, cursor_world) {
            push_command(state, command);
        }
        if input::just_pressed(&input, &state.prev_keys, KeyCode::Digit1) {
            queue_hotkey(state, UnitKind::Infantry);
        }
        if input::just_pressed(&input, &state.prev_keys, KeyCode::Digit2) {
            queue_hotkey(state, UnitKind::Tank);
        }
        if input::just_pressed(&input, &state.prev_keys, KeyCode::KeyX) {
            push_command(state, PlayerCommand::Stop);
        }
    }
    if input::just_pressed(&input, &state.prev_keys, KeyCode::F2) {
        state.particles_enabled = !state.particles_enabled;
        if !state.particles_enabled {
            state.particles.clear();
        }
    }
    if input::just_pressed(&input, &state.prev_keys, KeyCode::F3) {
        state.debug_overlay = !state.debug_overlay;
    }
    if input::just_pressed(&input, &state.prev_keys, KeyCode::F4) {
        state.lighting.set_enabled(!state.lighting.is_enabled());
    }
    if input::just_pressed(&input, &state.prev_keys, KeyCode::KeyI) {
        let integer_scaling = !state.camera.integer_scaling();
        state.camera.set_integer_scaling(integer_scaling);
    }
    if matches!(state.screen, Screen::GameOver(_))
        && input::just_pressed(&input, &state.prev_keys, KeyCode::KeyR)
    {
        start_replay(state);
    }

    // 7b. Persistence hotkeys (file I/O lives in the game crate).
    persistence_ui::handle_hotkeys(state, &input);

    // 8. Audio listener follows the camera.
    state
        .audio
        .set_listener(state.camera.position().x, state.camera.position().y);

    // 9. World draw commands (hidden behind the title screen).
    if state.screen.shows_world() {
        render::draw_terrain(
            &state.game,
            &mut state.renderer,
            &state.assets,
            &state.camera,
            w,
            h,
        );
        render::draw_entities(
            &state.game,
            &mut state.renderer,
            &state.assets,
            &state.camera,
            &state.presentation,
        );
        render::draw_projectiles(&state.game, &mut state.renderer);
        if state.particles_enabled {
            render::draw_particles(&state.particles, &mut state.renderer);
        }
        if let Some(start) = state.drag_start {
            render::draw_selection_box(&mut state.renderer, start, cursor_world);
        }
    }

    // 10. Resolve the world through the light map and the post chain. The
    //     off-screen targets track the window size.
    let gl = engine.context.gl();
    let pixel_w = size.width.max(1);
    let pixel_h = size.height.max(1);
    if state.post.size() != (pixel_w, pixel_h) {
        state
            .post
            .resize(gl, &mut state.resources, pixel_w, pixel_h);
    }
    if state.lighting.size() != (pixel_w, pixel_h) {
        state
            .lighting
            .resize(gl, &mut state.resources, pixel_w, pixel_h);
    }
    state.post.begin(gl);
    // Only the world is in the queue at this point: draw it into the scene
    // target, then multiply in the light map before compositing.
    state.renderer.flush(gl, &state.resources);
    if state.lighting.is_enabled() {
        // Game policy lives in the game crate; the engine only accumulates.
        let (lights, ambient) = render::scene_lights(&state.game);
        let view_proj = state.camera.view_projection(w, h);
        state.lighting.set_ambient(ambient);
        state.lighting.clear(gl);
        for light in lights {
            state
                .lighting
                .add_light(gl, &state.resources, &view_proj, light);
        }
    }
    match state.post.texture(&state.resources) {
        Some(scene) => match state.lighting.apply(gl, &state.resources, scene) {
            Some(lit) => {
                state
                    .post
                    .end_and_apply_texture(gl, &state.resources, lit, pixel_w, pixel_h)
            }
            None => state
                .post
                .end_and_apply(gl, &state.resources, pixel_w, pixel_h),
        },
        None => state
            .post
            .end_and_apply(gl, &state.resources, pixel_w, pixel_h),
    }

    // 11. Screen UI, drawn over the resolved frame so lighting and the post
    //     chain never darken or distort text.
    match state.screen {
        Screen::Menu => overlays::draw_menu(engine, state, w, h, mouse, clicked),
        Screen::Playing | Screen::Replay => {
            hud::draw_overlay(
                &mut state.renderer,
                &state.assets,
                &state.camera,
                Vec2::new(w, h),
                hud::HudStats {
                    fps: state.fps,
                    units: state.game.unit_count(),
                    tick: state.game.sim().tick,
                    projectiles: state.game.projectile_count(),
                    zoom: state.camera.zoom(),
                },
                &mut state.hud_cache,
            );
            if state.debug_overlay {
                let samples = state.game.profiler().report();
                hud::draw_profile(
                    &mut state.renderer,
                    &state.assets,
                    &state.camera,
                    w,
                    h,
                    &samples,
                );
            }
            hud::draw_game_hud(
                &state.game,
                &mut state.renderer,
                &state.assets,
                &state.camera,
                w,
                h,
                &mut state.hud_cache,
            );
            if matches!(state.screen, Screen::Replay) {
                hud::draw_replay_banner(&mut state.renderer, &state.assets, &state.camera, w, h);
            }
        }
        Screen::Paused => overlays::draw_pause(engine, state, w, h, mouse, clicked),
        Screen::GameOver(outcome) => {
            overlays::draw_game_over(engine, state, outcome, w, h, mouse, clicked)
        }
    }
    let gl = engine.context.gl();
    state.renderer.flush(gl, &state.resources);
    state.resources.flush_deletions(gl);

    // 12. Game events -> procedural SFX (positions converted to world pixels).
    //     The queues were drained in 5c so particles could use them too.
    for event in events {
        let (id, x, y) = event_sfx(&event);
        state.audio.play_sfx(id, x * TILE, y * TILE);
    }
    for event in build_events {
        match event {
            BuildEvent::UnitProduced { x, y, .. } => {
                state.audio.play_sfx(sfx::BLIP, x * TILE, y * TILE);
            }
            BuildEvent::BuildingDestroyed { x, y, .. } => {
                state.audio.play_sfx(sfx::IMPACT, x * TILE, y * TILE);
            }
            BuildEvent::UnitQueued { .. } => {
                state.audio.play_sfx(
                    sfx::BLIP,
                    state.camera.position().x,
                    state.camera.position().y,
                );
            }
            BuildEvent::InsufficientResources { .. } => {}
        }
    }
    state.audio.update();

    // 13. Remember edge state for the next frame.
    state.prev_left = input.left;
    state.prev_right = input.right;
    // `KeySet` is `Copy`: no clear/extend, no allocation.
    state.prev_keys = input.keys;
}
