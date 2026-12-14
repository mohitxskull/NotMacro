//! The per-frame pipeline: timing, simulation, input dispatch, drawing and SFX.

use std::time::Instant;

use notmacro_engine::audio::sfx;
use notmacro_engine::glam::Vec2;
use notmacro_engine::Engine;
use notmacro_engine::KeyCode;
use notmacro_game::world::UnitKind;
use notmacro_game::world::{BuildEvent, GameEvent, GameOutcome, PlayerCommand};

use super::input::{self, FrameInput};
use super::screen::Screen;
use super::state::{
    finish_recording, push_command, queue_hotkey, record_checksum, start_replay, AppState, TILE,
};
use super::{hud, persistence_ui, render, screens};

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
    let size = engine.context.window.inner_size();
    let w = size.width as f32;
    let h = size.height as f32;
    state.renderer.set_viewport(w, h);

    // 3. Input snapshot.
    let input: FrameInput = input::read_input(engine);
    let focused = engine.context.input.focused;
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
                let before = state.game.sim().tick;
                state.game.advance(dt);
                if state.game.sim().tick != before {
                    record_checksum(state);
                }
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

    // 6. Camera pan / zoom (world interaction is disabled off-screen).
    if state.screen.is_playing() {
        input::update_camera(state, &input, wheel, dtf);
    } else {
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
        .set_listener(state.camera.position.x, state.camera.position.y);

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
        render::draw_buildings(&state.game, &mut state.renderer, &state.camera);
        render::draw_units(
            &state.game,
            &mut state.renderer,
            &state.assets,
            &state.camera,
        );
        render::draw_projectiles(&state.game, &mut state.renderer);
        if let Some(start) = state.drag_start {
            render::draw_selection_box(&mut state.renderer, start, cursor_world);
        }
    }

    // 10. Screen UI.
    match state.screen {
        Screen::Menu => screens::draw_menu(engine, state, w, h, mouse, clicked),
        Screen::Playing | Screen::Replay => {
            hud::draw_overlay(
                &mut state.renderer,
                &state.assets,
                &state.camera,
                w,
                h,
                state.fps,
                state.game.unit_count(),
                state.game.sim().tick,
                state.game.projectile_count(),
                state.camera.zoom,
                &mut state.hud_cache,
            );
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
        Screen::Paused => screens::draw_pause(engine, state, w, h, mouse, clicked),
        Screen::GameOver(outcome) => {
            screens::draw_game_over(engine, state, outcome, w, h, mouse, clicked)
        }
    }

    // 11. Flush GPU work, then deferred deletions.
    state.renderer.flush(&engine.context.gl, &state.resources);
    state.resources.flush_deletions(&engine.context.gl);

    // 12. Game events -> procedural SFX (positions converted to world pixels).
    for event in state.game.drain_events() {
        let (id, x, y) = event_sfx(&event);
        state.audio.play_sfx(id, x * TILE, y * TILE);
    }
    for event in state.game.drain_build_events() {
        match event {
            BuildEvent::UnitProduced { x, y, .. } => {
                state.audio.play_sfx(sfx::BLIP, x * TILE, y * TILE);
            }
            BuildEvent::BuildingDestroyed { x, y, .. } => {
                state.audio.play_sfx(sfx::IMPACT, x * TILE, y * TILE);
            }
            BuildEvent::UnitQueued { .. } => {
                state
                    .audio
                    .play_sfx(sfx::BLIP, state.camera.position.x, state.camera.position.y);
            }
            BuildEvent::InsufficientResources { .. } => {}
        }
    }
    state.audio.update();

    // 13. Remember edge state for the next frame.
    state.prev_left = input.left;
    state.prev_right = input.right;
    state.prev_keys.clear();
    state.prev_keys.extend(input.keys.iter().copied());
}
