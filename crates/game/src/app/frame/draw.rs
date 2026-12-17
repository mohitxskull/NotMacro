//! Presentation half of the frame pipeline.
//!
//! Builds the world draw commands, resolves them through the light map and post
//! chain, and draws the screen UI over the result. Split out of `frame.rs` to
//! keep that file inside the source-size guard; behaviour is unchanged.

use notmacro_engine::prelude::{Engine, Vec2};

use crate::app::input;
use crate::app::render as world_render;
use crate::app::screen::{HelpMode, Screen};
use crate::app::state::AppState;
use crate::app::{hud, overlays};

/// Draws one rendered frame for the current screen.
///
/// `w`/`h` are the window size in pixels, `mouse`/`clicked` the pointer state
/// and `cursor_world` the cursor in world space (for the selection box).
pub(super) fn present(
    engine: &mut Engine,
    state: &mut AppState,
    w: f32,
    h: f32,
    mouse: Vec2,
    clicked: bool,
    cursor_world: Vec2,
) {
    // World draw commands (hidden behind the title screen).
    if state.screen.shows_world() {
        world_render::draw_terrain(
            &state.game,
            &mut state.renderer,
            &state.assets,
            &state.camera,
            w,
            h,
        );
        world_render::draw_entities(
            &state.game,
            &mut state.renderer,
            &state.assets,
            &state.camera,
            &state.presentation,
        );
        world_render::draw_projectiles(&state.game, &mut state.renderer);
        if state.particles_enabled {
            world_render::draw_particles(&state.particles, &mut state.renderer);
        }
    }

    // Resolve the world through the light map and the post chain. The
    // off-screen targets track the window size.
    let size = engine.context().window().inner_size();
    let gl = engine.context().gl_context();
    let pixel_w = size.width.max(1);
    let pixel_h = size.height.max(1);
    if state.post.size() != (pixel_w, pixel_h) {
        state
            .post
            .resize(&gl, &mut state.resources, pixel_w, pixel_h);
    }
    if state.lighting.size() != (pixel_w, pixel_h) {
        state
            .lighting
            .resize(&gl, &mut state.resources, pixel_w, pixel_h);
    }
    state.post.begin(&gl);
    // Only the world is in the queue at this point: draw it into the scene
    // target, then multiply in the light map before compositing.
    state.renderer.flush(gl.glow(), &state.resources);
    if state.lighting.is_enabled() {
        // Game policy lives in the game crate; the engine only accumulates.
        let (lights, ambient) = world_render::scene_lights(&state.game);
        let view_proj = state.camera.view_projection(w, h);
        state.lighting.set_ambient(ambient);
        state.lighting.clear(&gl);
        for light in lights {
            state
                .lighting
                .add_light(&gl, &state.resources, &view_proj, light);
        }
    }
    match state.post.texture(&state.resources) {
        Some(scene) => match state.lighting.apply(&gl, &state.resources, scene) {
            Some(lit) => {
                state
                    .post
                    .end_and_apply_texture(&gl, &state.resources, lit, pixel_w, pixel_h)
            }
            None => state
                .post
                .end_and_apply(&gl, &state.resources, pixel_w, pixel_h),
        },
        None => {
            // The light pass may already have started; `apply` will not run,
            // so put the caller's GL state back explicitly.
            state.lighting.restore_state(&gl);
            state
                .post
                .end_and_apply(&gl, &state.resources, pixel_w, pixel_h)
        }
    }

    // Unlit presentation overlays: submitted only after the world has been
    // resolved through lighting and post, so selection, team markers, the
    // marquee and destination feedback keep their screen-space readability.
    let tick = state.game.sim().tick;
    if state.screen.shows_world() {
        world_render::draw_unit_overlays(
            &state.game,
            &mut state.renderer,
            &state.camera,
            &state.presentation,
        );
        if let Some(start) = state.drag_start {
            world_render::draw_selection_box(&mut state.renderer, start, cursor_world);
        }
        world_render::draw_destination_marker(
            &state.destination,
            &mut state.renderer,
            tick,
            &state.camera,
        );
        // The ghost is a placement preview for a live command; it must not
        // hover over the pause or replay view.
        if let Some(mode) = state
            .build_mode
            .filter(|_| state.screen.world_commands_enabled())
        {
            let (x, y) = input::world_to_tile(cursor_world);
            let valid = state.game.can_build_at(x, y, mode.kind_code());
            world_render::draw_build_ghost(&mut state.renderer, x, y, valid);
        }
    }

    // Screen UI, drawn over the resolved frame so lighting and the post chain
    // never darken or distort text.
    match state.screen {
        Screen::Menu => overlays::draw_menu(engine, state, w, h, mouse, clicked),
        Screen::Playing | Screen::Replay | Screen::Paused => {
            hud::draw_overlay(
                &mut state.renderer,
                &state.assets,
                &state.camera,
                Vec2::new(w, h),
                hud::HudStats {
                    fps: state.fps,
                    units: state.game.visible_unit_count(),
                    tick: state.game.sim().tick,
                    projectiles: state.game.visible_projectile_count(),
                    zoom: state.camera.zoom(),
                },
                &mut state.hud_cache,
                hud::OverlayOptions {
                    help: HelpMode::for_screen(state.screen),
                    debug: state.debug_overlay,
                },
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
            if state.screen != Screen::Paused {
                let order = state.destination.active(tick);
                let queue_note = state.queue_note.and_then(|note| note.active(tick));
                hud::draw_game_hud(
                    &state.game,
                    &mut state.renderer,
                    &state.assets,
                    &state.camera,
                    Vec2::new(w, h),
                    &mut state.hud_cache,
                    hud::HudFeedback {
                        order,
                        queue_note,
                        build_mode: state.build_mode,
                        help: HelpMode::for_screen(state.screen),
                    },
                );
            }
            if matches!(state.screen, Screen::Replay) {
                hud::draw_replay_banner(&mut state.renderer, &state.assets, &state.camera, w, h);
            }
            if matches!(state.screen, Screen::Paused) {
                overlays::draw_pause(engine, state, w, h, mouse, clicked);
            }
        }
        Screen::GameOver(outcome) => {
            overlays::draw_game_over(engine, state, outcome, w, h, mouse, clicked)
        }
    }
    // Persistence feedback is presentation-only and belongs on every screen
    // that shows the world, including pause and game over.
    if state.screen.shows_world() {
        if let Some(note) = state.status_note.as_ref() {
            hud::draw_status_note(
                &mut state.renderer,
                &state.assets,
                &state.camera,
                Vec2::new(w, h),
                note,
            );
        }
    }
    let gl = engine.context().gl();
    state.renderer.flush(gl, &state.resources);
    state.resources.flush_deletions(gl);
}
