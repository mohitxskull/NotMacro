//! The per-frame pipeline: timing, ordered input, simulation, drawing and SFX.

use std::cell::{Cell, RefCell};
use std::time::Instant;

use notmacro_engine::prelude::{sfx, Engine, KeyCode, Vec2};
use notmacro_game::world::UnitKind;
use notmacro_game::world::{BuildEvent, GameEvent, GameOutcome, PlayerCommand, PLAYER_TEAM};

use super::events::{InputEvent, InputQueue};
use super::input::{self, FrameInput};
use super::screen::Screen;
use super::state::{
    finish_recording, leave_replay, push_command, queue_hotkey, reproducible_checksum,
    start_replay, AppState, BuildMode, QueueNote, QueueNoteState, TILE,
};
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

/// Applies one fresh key press, in the order the queue delivered it.
///
/// Every action here is an edge, so a tap that starts and ends between two
/// frames is handled exactly once. Held keys (pan/zoom) are read from the
/// snapshot instead.
fn handle_key(state: &mut AppState, key: KeyCode) {
    match key {
        // Escape first leaves build mode; only then does it act as the pause
        // key during play, replay exit, or P's mirror of the pause toggle.
        KeyCode::Escape if state.build_mode.is_some() => {
            state.build_mode = None;
            state.drag_start = None;
            return;
        }
        KeyCode::Escape | KeyCode::KeyP => {
            match state.screen {
                Screen::Playing => state.screen = Screen::Paused,
                Screen::Paused => state.screen = Screen::Playing,
                Screen::Replay => leave_replay(state),
                _ => {}
            }
            state.drag_start = None;
        }
        KeyCode::Digit1 if state.screen.is_playing() => queue_hotkey(state, UnitKind::Infantry),
        KeyCode::Digit2 if state.screen.is_playing() => queue_hotkey(state, UnitKind::Tank),
        KeyCode::KeyX if state.screen.is_playing() => push_command(state, PlayerCommand::Stop),
        KeyCode::KeyB if state.screen.is_playing() => {
            state.build_mode = Some(BuildMode::Barracks);
        }
        KeyCode::KeyH if state.screen.is_playing() => state.build_mode = Some(BuildMode::Hq),
        KeyCode::KeyC if state.screen.is_playing() => {
            push_command(state, PlayerCommand::CancelProduction);
        }
        KeyCode::F2 => {
            state.particles_enabled = !state.particles_enabled;
            if !state.particles_enabled {
                state.particles.clear();
            }
        }
        KeyCode::F3 => state.debug_overlay = !state.debug_overlay,
        KeyCode::F4 => state.lighting.set_enabled(!state.lighting.is_enabled()),
        KeyCode::KeyI => {
            let integer_scaling = !state.camera.integer_scaling();
            state.camera.set_integer_scaling(integer_scaling);
        }
        KeyCode::KeyR if matches!(state.screen, Screen::GameOver(_)) => start_replay(state),
        _ => {}
    }
    // Save/load/replay-export still live in `persistence_ui`; feeding it one
    // press at a time keeps quick taps (and double taps) intact.
    persistence_ui::handle_hotkeys(state, &FrameInput::press_only(key));
}

/// Drains this frame's ordered transitions exactly once.
///
/// Every transition acts at its place in the stream: wheel zoom is applied
/// when it is reached (so a pause later in the batch cannot swallow it, and a
/// zoom while paused stays paused), and pointer transitions resolve against
/// the camera as it is at that point (an F9 earlier in the batch may have
/// replaced it).
fn drain_events(state: &mut AppState, queue: &mut InputQueue, viewport: Vec2, cursor: Vec2) {
    while let Some(event) = queue.pop() {
        // Fresh presses are the only key edges that act; releases and
        // auto-repeats fall through and are ignored.
        if let Some(key) = event.key_press() {
            handle_key(state, key);
            continue;
        }
        match event {
            InputEvent::Key { .. } => {}
            InputEvent::Pointer {
                button,
                pressed,
                position,
                modifiers,
            } => {
                // Menus own their clicks; world gestures only exist in play.
                if state.screen.world_commands_enabled() {
                    let command = match state.build_mode {
                        Some(mode) => input::apply_build_pointer(
                            mode,
                            &mut state.drag_start,
                            button,
                            pressed,
                            position,
                            &state.camera,
                            viewport,
                        ),
                        None => input::apply_pointer(
                            &mut state.drag_start,
                            button,
                            pressed,
                            position,
                            modifiers,
                            &state.camera,
                            viewport,
                        ),
                    };
                    if let Some(command) = command {
                        push_command(state, command);
                    }
                }
            }
            InputEvent::Wheel { delta } => {
                // Zooming is a camera action, so a replay spectator keeps it.
                if state.screen.camera_enabled() {
                    input::apply_wheel_zoom(state, delta, cursor, viewport);
                }
            }
            InputEvent::Focused(focused) => {
                if !focused {
                    // No release arrives while unfocused: cancel the gesture.
                    state.drag_start = None;
                }
            }
            // Pointer transitions carry the modifiers held at press time, so
            // the latest state needs no further handling here.
            InputEvent::ModifiersChanged(_) => {}
        }
    }
}

pub(super) fn update(engine: &mut Engine, state: &mut AppState, queue: &mut InputQueue) {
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
    if let Some(note) = state.status_note.as_mut() {
        if !note.tick(dtf) {
            state.status_note = None;
        }
    }

    // 2. Viewport.
    let size = engine.context().window().inner_size();
    let w = size.width as f32;
    let h = size.height as f32;
    state.renderer.set_viewport(w, h);
    let viewport = Vec2::new(w, h);

    // 3. Held-state snapshot (continuous controls and the UI pointer) plus the
    //    ordered transitions queued since the last frame.
    let held = input::read_held(engine);
    // The engine still accumulates wheel deltas for the closure API; the queue
    // is the ordered source now, so drop the accumulator.
    let _ = engine.take_scroll();
    drain_events(state, queue, viewport, held.mouse);

    // Still-pressed edges for the immediate-mode menus, which operate on the
    // snapshot. World gestures above never use these.
    let clicked = held.left && !state.prev_left;
    state.prev_left = held.left;

    // Profiling is only collected while the debug panel is visible; the
    // schedule times every system unconditionally, so the switch lives here.
    state.game.profiler().set_enabled(state.debug_overlay);

    // 4. Deterministic simulation: play, or replay a recorded command log.
    //    Advancing is paused while the window is unfocused.
    let focused = engine.context().input().focused;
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
                        // One shared policy (also used when loading): only a
                        // tick whose inbox is empty is reproducible by playback.
                        if let Some(checksum) = reproducible_checksum(game) {
                            if let Some(recorder) = state.recorder.as_mut() {
                                recorder.record_checksum(tick, checksum);
                            }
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
                    // Playback ended: return to the completed session's result
                    // (never a synthesized Match Over for an ongoing replay).
                    leave_replay(state);
                }
            }
            _ => {}
        }
    }

    // 4b. Presentation animations follow the simulation tick (one update per
    //     elapsed tick), never the wall clock, so replays look identical.
    state.presentation.sync(state.game.sim().tick);

    // 4c. Presentation events are drained once and shared by particles and
    //     audio below. Particles are cosmetic: they use the frame delta and a
    //     presentation RNG, never the simulation clock or RNG.
    state.game.drain_events_into(&mut state.events);
    state.game.drain_build_events_into(&mut state.build_events);
    // Presentation must not reveal what the player cannot see: drop events on
    // hidden ground before they spawn particles or play sounds.
    {
        let game = &state.game;
        state.events.retain(|event| {
            let (_, x, y) = event_sfx(event);
            game.is_visible(x as i32, y as i32)
        });
        state.build_events.retain(|event| match *event {
            BuildEvent::UnitProduced { team, x, y, .. }
            | BuildEvent::BuildingDestroyed { team, x, y, .. } => {
                team == PLAYER_TEAM || game.is_visible(x as i32, y as i32)
            }
            BuildEvent::UnitQueued { .. }
            | BuildEvent::QueueRejected { .. }
            | BuildEvent::ProductionCancelled { .. } => true,
        });
    }
    // Remember the last player production acknowledgment for a few ticks so
    // the HUD can still show it after this frame's events are drained.
    let tick = state.game.sim().tick;
    for event in &state.build_events {
        if let Some(note) = QueueNote::from_event(*event) {
            state.queue_note = Some(QueueNoteState::new(note, tick));
        }
    }
    if state.particles_enabled {
        render::spawn_event_particles(&mut state.particles, &state.events);
        render::spawn_build_particles(&mut state.particles, &state.build_events);
    }
    state.particles.update(dtf);

    // 5. Camera pan / zoom (world interaction is disabled off-screen, but a
    //    replay is watched and keeps the camera).
    if state.screen.camera_enabled() {
        input::update_camera(state, &held, dtf, viewport);
    } else {
        // Keep the smoothing target with the camera so resuming does not jump.
        state.camera_target = state.camera.position();
        state.renderer.set_camera(state.camera);
    }

    // 6. Cursor in world space for the selection box and drawing.
    let cursor = held.mouse;
    let cursor_world = state.camera.screen_to_world(cursor.x, cursor.y, w, h);

    // 7. Audio listener follows the camera.
    state
        .audio
        .set_listener(state.camera.position().x, state.camera.position().y);

    // 8-10. Draw the world, resolve it through lighting/post and draw the UI.
    draw::present(engine, state, w, h, cursor, clicked, cursor_world);

    // 11. Game events -> procedural SFX (positions converted to world pixels).
    //     The queues were drained in 4c so particles could use them too.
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
            BuildEvent::QueueRejected { .. } | BuildEvent::ProductionCancelled { .. } => {}
        }
    }
    state.audio.update();

    // `prev_keys` stays empty: `persistence_ui` compares against it and is fed
    // one press at a time above, so an empty previous set is what makes each
    // tap fire exactly once.
}
