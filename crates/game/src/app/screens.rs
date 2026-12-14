//! Full-screen menu, pause and match-result overlays.

use notmacro_engine::glam::Vec2;
use notmacro_engine::Engine;
use notmacro_game::world::GameOutcome;

use super::screen::Screen;
use super::state::{restart, start_replay, AppState};
use super::ui::{self, Rect};

/// Asks the engine to stop after this frame.
///
/// The event loop then returns from `run_with_teardown`, which releases the
/// GPU resources while the GL context is still current and drops the audio
/// stream normally. This replaces `std::process::exit`, which skipped all of
/// that.
pub(super) fn quit_now(engine: &mut Engine) {
    engine.request_exit();
}

pub(super) fn draw_menu(
    engine: &mut Engine,
    state: &mut AppState,
    w: f32,
    h: f32,
    mouse: Vec2,
    clicked: bool,
) {
    let camera = state.camera;
    let assets = &state.assets;
    let renderer = &mut state.renderer;

    ui::fill(
        renderer,
        &camera,
        w,
        h,
        Rect::new(0.0, 0.0, w, h),
        [0.04, 0.05, 0.08, 1.0],
    );
    let title_scale = 6.0;
    let title = "NotMacro";
    ui::text(
        renderer,
        assets,
        &camera,
        w,
        h,
        (w - ui::text_width(title, title_scale)) * 0.5,
        h * 0.22,
        title_scale,
        title,
        [0.75, 0.88, 1.0, 1.0],
    );

    let bw = 240.0;
    let bh = 54.0;
    let bx = (w - bw) * 0.5;
    let play = Rect::new(bx, h * 0.48, bw, bh);
    let quit = Rect::new(bx, h * 0.48 + bh + 20.0, bw, bh);

    if ui::button(
        assets, renderer, &camera, w, h, "Play", play, mouse, clicked,
    ) {
        state.screen = Screen::Playing;
    }
    if ui::button(
        assets, renderer, &camera, w, h, "Quit", quit, mouse, clicked,
    ) {
        quit_now(engine);
    }
}

pub(super) fn draw_pause(
    engine: &mut Engine,
    state: &mut AppState,
    w: f32,
    h: f32,
    mouse: Vec2,
    clicked: bool,
) {
    let camera = state.camera;
    let assets = &state.assets;
    let renderer = &mut state.renderer;

    ui::fill(
        renderer,
        &camera,
        w,
        h,
        Rect::new(0.0, 0.0, w, h),
        [0.0, 0.0, 0.0, 0.55],
    );
    let panel = Rect::new((w - 360.0) * 0.5, (h - 300.0) * 0.5, 360.0, 300.0);
    ui::fill(renderer, &camera, w, h, panel, [0.07, 0.09, 0.13, 0.96]);
    let title = "Paused";
    ui::text(
        renderer,
        assets,
        &camera,
        w,
        h,
        panel.x + (panel.w - ui::text_width(title, 4.0)) * 0.5,
        panel.y + 34.0,
        4.0,
        title,
        [0.85, 0.92, 1.0, 1.0],
    );

    let bw = 240.0;
    let bh = 50.0;
    let bx = panel.x + (panel.w - bw) * 0.5;
    let resume = Rect::new(bx, panel.y + 130.0, bw, bh);
    let quit = Rect::new(bx, panel.y + 200.0, bw, bh);
    if ui::button(
        assets, renderer, &camera, w, h, "Resume", resume, mouse, clicked,
    ) {
        state.screen = Screen::Playing;
    }
    if ui::button(
        assets, renderer, &camera, w, h, "Quit", quit, mouse, clicked,
    ) {
        quit_now(engine);
    }
}

pub(super) fn draw_game_over(
    engine: &mut Engine,
    state: &mut AppState,
    outcome: GameOutcome,
    w: f32,
    h: f32,
    mouse: Vec2,
    clicked: bool,
) {
    let camera = state.camera;
    let assets = &state.assets;
    let renderer = &mut state.renderer;

    ui::fill(
        renderer,
        &camera,
        w,
        h,
        Rect::new(0.0, 0.0, w, h),
        [0.0, 0.0, 0.0, 0.6],
    );
    let panel = Rect::new((w - 420.0) * 0.5, (h - 380.0) * 0.5, 420.0, 380.0);
    ui::fill(renderer, &camera, w, h, panel, [0.07, 0.09, 0.13, 0.97]);

    let (title, color) = match outcome {
        GameOutcome::PlayerWon => ("Victory", [0.55, 1.0, 0.6, 1.0]),
        GameOutcome::PlayerLost => ("Defeat", [1.0, 0.5, 0.45, 1.0]),
        GameOutcome::Ongoing => ("Match Over", [0.85, 0.92, 1.0, 1.0]),
    };
    ui::text(
        renderer,
        assets,
        &camera,
        w,
        h,
        panel.x + (panel.w - ui::text_width(title, 5.0)) * 0.5,
        panel.y + 40.0,
        5.0,
        title,
        color,
    );

    let bw = 240.0;
    let bh = 50.0;
    let bx = panel.x + (panel.w - bw) * 0.5;
    let restart_btn = Rect::new(bx, panel.y + 130.0, bw, bh);
    let watch_btn = Rect::new(bx, panel.y + 195.0, bw, bh);
    let quit = Rect::new(bx, panel.y + 260.0, bw, bh);
    let restart_clicked = ui::button(
        assets,
        renderer,
        &camera,
        w,
        h,
        "Restart",
        restart_btn,
        mouse,
        clicked,
    );
    let watch_clicked = ui::button(
        assets,
        renderer,
        &camera,
        w,
        h,
        "Watch Replay",
        watch_btn,
        mouse,
        clicked,
    );
    let quit_clicked = ui::button(
        assets, renderer, &camera, w, h, "Quit", quit, mouse, clicked,
    );
    if restart_clicked {
        restart(state);
    }
    if watch_clicked {
        start_replay(state);
    }
    if quit_clicked {
        quit_now(engine);
    }
}
