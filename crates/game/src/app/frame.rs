//! The per-frame pipeline: timing, simulation, input dispatch, drawing and SFX.

use std::cell::{Cell, RefCell};
use std::time::Instant;

use notmacro_engine::prelude::{sfx, Engine, KeyCode, Vec2};
use notmacro_game::world::UnitKind;
use notmacro_game::world::{BuildEvent, GameEvent, GameOutcome, PlayerCommand};

use super::input::{self, FrameInput};
use super::screen::Screen;
use super::state::{finish_recording, push_command, queue_hotkey, start_replay, AppState, TILE};
use super::{persistence_ui, render};

mod draw;

/// Record one replay checksum every this many simulation ticks.
///
/// A whole-state checksum costs about as much as a simulation tick (it queries
/// the ECS, hashes the map and fog bitmaps and runs a parallel row pass), so
/// sampling keeps replay verification meaningful without paying that cost 60
/// times a second.
const CHECKSUM_INTERVAL: u64 = 180;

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
    let size = engine.context().window().inner_size();
    let w = size.width as f32;
    let h = size.height as f32;
    state.renderer.set_viewport(w, h);

    // 3. Input snapshot.
    let input: FrameInput = input::read_input(engine);
    let focused = engine.context().input().focused;
    if !focused {
        // Losing focus mid-drag must cancel it: the release event never
        // arrives, so the next frame would otherwise issue a Select for a drag
        // the user never finished.
        state.drag_start = None;
    }
    let wheel = engine.take_scroll();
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

    // Profiling is only collected while the debug panel is visible; the
    // schedule times every system unconditionally, so the switch lives here.
    state.game.profiler().set_enabled(state.debug_overlay);

    // 5. Deterministic simulation: play, or replay a recorded command log.
    //    Advancing is paused while the window is unfocused.
    if focused {
        match state.screen {
            Screen::Playing => {
                // Checksums are sampled inside the tick hook (one per
                // `CHECKSUM_INTERVAL`, in tick order) rather than once per
                // rendered frame, so a frame that catches up N ticks records
                // the due samples of all N ticks.
                state.game.advance_with_after_tick(
                    dt,
                    |_| Vec::new(),
                    |game| {
                        // No recorder means nobody will ever read the
                        // checksum, so do not pay for it. When recording, keep
                        // one sample per interval instead of one per tick.
                        if state.recorder.is_none() {
                            return;
                        }
                        let tick = game.sim().tick;
                        if !tick.is_multiple_of(CHECKSUM_INTERVAL) {
                            return;
                        }
                        // The checksum includes the pending-command inbox, and
                        // playback schedules commands just in time, so only a
                        // tick with an empty inbox is reproducible by the
                        // replay. Sampling others would report false mismatches.
                        if game.pending_commands().next().is_some() {
                            return;
                        }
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
                if let Some(player) = state.playback.take() {
                    // The command feed needs `&mut player` while the after-tick
                    // hook needs `&player`; a `RefCell` lets both closures
                    // capture it and only borrow while they actually run.
                    let player = RefCell::new(player);
                    let mismatch = Cell::new(None::<u64>);
                    state.game.advance_with_after_tick(
                        dt,
                        |tick| {
                            player
                                .borrow_mut()
                                .commands_for_tick(tick)
                                .into_iter()
                                .filter_map(|bytes| PlayerCommand::from_bytes(&bytes).ok())
                                .collect()
                        },
                        |game| {
                            let tick = game.sim().tick;
                            let player = player.borrow();
                            let recorded = player
                                .replay()
                                .checksums()
                                .binary_search_by_key(&tick, |(recorded, _)| *recorded)
                                .is_ok();
                            // Only compute the (expensive) checksum on ticks
                            // the recording actually sampled.
                            if !recorded {
                                return;
                            }
                            if player.verify_checksum(tick, game.checksum()) == Some(false)
                                && mismatch.get().is_none()
                            {
                                mismatch.set(Some(tick));
                            }
                        },
                    );
                    state.playback = Some(player.into_inner());
                    if let Some(tick) = mismatch.get() {
                        eprintln!("replay checksum mismatch at tick {tick}");
                    }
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
    state.game.drain_events_into(&mut state.events);
    state.game.drain_build_events_into(&mut state.build_events);
    if state.particles_enabled {
        render::spawn_event_particles(&mut state.particles, &state.events);
        render::spawn_build_particles(&mut state.particles, &state.build_events);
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

    // 9-11. Draw the world, resolve it through lighting/post and draw the UI.
    draw::present(engine, state, w, h, mouse, clicked, cursor_world);

    // 12. Game events -> procedural SFX (positions converted to world pixels).
    //     The queues were drained in 5c so particles could use them too.
    for event in state.events.drain(..) {
        let (id, x, y) = event_sfx(&event);
        state.audio.play_sfx(id, x * TILE, y * TILE);
    }
    for event in state.build_events.drain(..) {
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
