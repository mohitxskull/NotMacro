//! Full-screen menu, pause and match-result overlays.

use notmacro_engine::prelude::{Engine, Vec2};
use notmacro_game::world::GameOutcome;

use super::screen::Screen;
use super::state::{restart, start_replay, AppState};
use super::ui::{self, Pointer, Rect, TextStyle};

// --- Main menu --------------------------------------------------------------

/// Title glyph scale on the main menu.
const MENU_TITLE_SCALE: f32 = 6.0;
/// Main-menu button size.
const MENU_BUTTON_W: f32 = 240.0;
const MENU_BUTTON_H: f32 = 54.0;
/// Vertical gap between main-menu buttons.
const MENU_BUTTON_GAP: f32 = 20.0;
/// Where the main-menu button column starts, as a fraction of screen height.
const MENU_BUTTON_TOP: f32 = 0.48;

// --- Pause overlay ----------------------------------------------------------

const PAUSE_PANEL_W: f32 = 360.0;
const PAUSE_PANEL_H: f32 = 300.0;
const PAUSE_TITLE_SCALE: f32 = 4.0;
const PAUSE_TITLE_Y: f32 = 34.0;
const PAUSE_BUTTON_W: f32 = 240.0;
const PAUSE_BUTTON_H: f32 = 50.0;
const PAUSE_RESUME_Y: f32 = 130.0;
const PAUSE_QUIT_Y: f32 = 200.0;

// --- Game-over overlay ------------------------------------------------------

const OVER_PANEL_W: f32 = 420.0;
const OVER_PANEL_H: f32 = 380.0;
const OVER_TITLE_SCALE: f32 = 5.0;
const OVER_TITLE_Y: f32 = 40.0;
const OVER_BUTTON_W: f32 = 240.0;
const OVER_BUTTON_H: f32 = 50.0;
const OVER_RESTART_Y: f32 = 130.0;
const OVER_WATCH_Y: f32 = 195.0;
const OVER_QUIT_Y: f32 = 260.0;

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
    let viewport = Vec2::new(w, h);
    let pointer = Pointer {
        pos: mouse,
        clicked,
    };

    ui::fill(
        renderer,
        &camera,
        w,
        h,
        Rect::new(0.0, 0.0, w, h),
        [0.04, 0.05, 0.08, 1.0],
    );
    let title = "NotMacro";
    ui::text(
        renderer,
        assets,
        &camera,
        viewport,
        Vec2::new(
            (w - ui::text_width(title, MENU_TITLE_SCALE)) * 0.5,
            h * 0.22,
        ),
        TextStyle::new(MENU_TITLE_SCALE, [0.75, 0.88, 1.0, 1.0]),
        title,
    );

    let bx = (w - MENU_BUTTON_W) * 0.5;
    let play = Rect::new(bx, h * MENU_BUTTON_TOP, MENU_BUTTON_W, MENU_BUTTON_H);
    let quit = Rect::new(
        bx,
        h * MENU_BUTTON_TOP + MENU_BUTTON_H + MENU_BUTTON_GAP,
        MENU_BUTTON_W,
        MENU_BUTTON_H,
    );

    if ui::button(assets, renderer, &camera, viewport, "Play", play, pointer) {
        state.screen = Screen::Playing;
    }
    if ui::button(assets, renderer, &camera, viewport, "Quit", quit, pointer) {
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
    let viewport = Vec2::new(w, h);
    let pointer = Pointer {
        pos: mouse,
        clicked,
    };

    ui::fill(
        renderer,
        &camera,
        w,
        h,
        Rect::new(0.0, 0.0, w, h),
        [0.0, 0.0, 0.0, 0.55],
    );
    let panel = Rect::new(
        (w - PAUSE_PANEL_W) * 0.5,
        (h - PAUSE_PANEL_H) * 0.5,
        PAUSE_PANEL_W,
        PAUSE_PANEL_H,
    );
    ui::fill(renderer, &camera, w, h, panel, [0.07, 0.09, 0.13, 0.96]);
    let title = "Paused";
    ui::text(
        renderer,
        assets,
        &camera,
        viewport,
        Vec2::new(
            panel.x + (panel.w - ui::text_width(title, PAUSE_TITLE_SCALE)) * 0.5,
            panel.y + PAUSE_TITLE_Y,
        ),
        TextStyle::new(PAUSE_TITLE_SCALE, [0.85, 0.92, 1.0, 1.0]),
        title,
    );

    let bx = panel.x + (panel.w - PAUSE_BUTTON_W) * 0.5;
    let resume = Rect::new(bx, panel.y + PAUSE_RESUME_Y, PAUSE_BUTTON_W, PAUSE_BUTTON_H);
    let quit = Rect::new(bx, panel.y + PAUSE_QUIT_Y, PAUSE_BUTTON_W, PAUSE_BUTTON_H);
    if ui::button(
        assets, renderer, &camera, viewport, "Resume", resume, pointer,
    ) {
        state.screen = Screen::Playing;
    }
    if ui::button(assets, renderer, &camera, viewport, "Quit", quit, pointer) {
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
    let viewport = Vec2::new(w, h);
    let pointer = Pointer {
        pos: mouse,
        clicked,
    };

    ui::fill(
        renderer,
        &camera,
        w,
        h,
        Rect::new(0.0, 0.0, w, h),
        [0.0, 0.0, 0.0, 0.6],
    );
    let panel = Rect::new(
        (w - OVER_PANEL_W) * 0.5,
        (h - OVER_PANEL_H) * 0.5,
        OVER_PANEL_W,
        OVER_PANEL_H,
    );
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
        viewport,
        Vec2::new(
            panel.x + (panel.w - ui::text_width(title, OVER_TITLE_SCALE)) * 0.5,
            panel.y + OVER_TITLE_Y,
        ),
        TextStyle::new(OVER_TITLE_SCALE, color),
        title,
    );

    let bx = panel.x + (panel.w - OVER_BUTTON_W) * 0.5;
    let restart_btn = Rect::new(bx, panel.y + OVER_RESTART_Y, OVER_BUTTON_W, OVER_BUTTON_H);
    let watch_btn = Rect::new(bx, panel.y + OVER_WATCH_Y, OVER_BUTTON_W, OVER_BUTTON_H);
    let quit = Rect::new(bx, panel.y + OVER_QUIT_Y, OVER_BUTTON_W, OVER_BUTTON_H);
    let restart_clicked = ui::button(
        assets,
        renderer,
        &camera,
        viewport,
        "Restart",
        restart_btn,
        pointer,
    );
    let watch_clicked = ui::button(
        assets,
        renderer,
        &camera,
        viewport,
        "Watch Replay",
        watch_btn,
        pointer,
    );
    let quit_clicked = ui::button(assets, renderer, &camera, viewport, "Quit", quit, pointer);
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
