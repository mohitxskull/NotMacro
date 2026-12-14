//! Bitmap-font overlays: the in-game HUD and the debug stats panel.

use notmacro_engine::profiler::Sample;
use notmacro_engine::renderer::{Camera2D, Renderer};
use notmacro_game::world::UnitKind;
use notmacro_game::world::{Game, PLAYER_TEAM};

use super::assets::Assets;
use super::ui;

/// Inputs that determine the bottom-left HUD text: minerals, queue length,
/// building count and optional production `(kind, remaining)`.
type HudKey = (i32, usize, usize, Option<(UnitKind, u32)>);

/// Cached HUD strings, rebuilt only when their inputs change.
///
/// The HUD is redrawn every frame but its contents change far less often, so
/// formatting is keyed on the raw values rather than run unconditionally.
#[derive(Default)]
pub(super) struct HudCache {
    stats_key: Option<(i32, usize, u64)>,
    stats: String,
    info_key: Option<(usize, u32)>,
    info: String,
    hud_key: Option<HudKey>,
    hud_status: String,
    hud_production: String,
}

impl HudCache {
    fn stats(&mut self, fps: f32, units: usize, tick: u64) -> &str {
        let key = (fps.round() as i32, units, tick);
        if self.stats_key != Some(key) {
            self.stats_key = Some(key);
            self.stats = format!("FPS: {} ENT: {} TICK: {}", key.0, key.1, key.2);
        }
        &self.stats
    }

    fn info(&mut self, projectiles: usize, zoom: f32) -> &str {
        let key = (projectiles, zoom.to_bits());
        if self.info_key != Some(key) {
            self.info_key = Some(key);
            self.info = format!("PROJ: {} ZOOM: {:.2}", key.0, zoom);
        }
        &self.info
    }

    fn hud(
        &mut self,
        minerals: i32,
        queue: usize,
        buildings: usize,
        production: Option<(UnitKind, u32)>,
    ) -> (&str, &str) {
        let key = (minerals, queue, buildings, production);
        if self.hud_key != Some(key) {
            self.hud_key = Some(key);
            self.hud_status = format!("MIN: {minerals}  QUEUE: {queue}  BLD: {buildings}");
            self.hud_production = match production {
                Some((kind, remaining)) => format!("PROD: {} {}T", unit_label(kind), remaining),
                None => "PROD: IDLE".to_string(),
            };
        }
        (&self.hud_status, &self.hud_production)
    }
}

/// Draws the FPS/entity/tick stats, projectile/zoom info and the control help.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_overlay(
    renderer: &mut Renderer,
    assets: &Assets,
    camera: &Camera2D,
    w: f32,
    h: f32,
    fps: f32,
    units: usize,
    tick: u64,
    projectiles: usize,
    zoom: f32,
    cache: &mut HudCache,
) {
    let stats = cache.stats(fps, units, tick);
    ui::text(
        renderer, assets, camera, w, h, 8.0, 8.0, 2.0, stats, [1.0; 4],
    );
    let info = cache.info(projectiles, zoom);
    ui::text(
        renderer,
        assets,
        camera,
        w,
        h,
        8.0,
        30.0,
        2.0,
        info,
        [0.8, 0.9, 1.0, 1.0],
    );
    let help = "WASD PAN  ZOOM -/+ AND WHEEL  LMB SELECT  RMB MOVE  1 INF  2 TANK  ESC PAUSE  F3 DEBUG  F5 SAVE  F9 LOAD  F6 REPLAY";
    ui::text(
        renderer,
        assets,
        camera,
        w,
        h,
        8.0,
        52.0,
        1.5,
        help,
        [0.75, 0.8, 0.85, 1.0],
    );
}

/// Compact per-system profile panel (toggled with `F3`).
///
/// One line per scheduled system, right-aligned at the top of the screen:
/// mean milliseconds per call and the call count. The samples are sorted by
/// total time, so the hottest system is listed first.
pub(super) fn draw_profile(
    renderer: &mut Renderer,
    assets: &Assets,
    camera: &Camera2D,
    w: f32,
    h: f32,
    samples: &[Sample],
) {
    let scale = 1.2;
    let line_height = 9.0;
    let x = (w - 250.0).max(8.0);
    let mut y = 76.0;

    ui::text(
        renderer,
        assets,
        camera,
        w,
        h,
        x,
        y,
        scale,
        "PROFILE (ms/call)",
        [1.0, 0.85, 0.4, 1.0],
    );
    y += line_height;
    for sample in samples {
        let calls = sample.calls.max(1);
        let mean_ms = sample.total_ns as f64 / calls as f64 / 1.0e6;
        let line = format!("{:<16} {:>7.3} x{}", sample.name, mean_ms, sample.calls);
        ui::text(
            renderer,
            assets,
            camera,
            w,
            h,
            x,
            y,
            scale,
            &line,
            [0.8, 0.95, 0.85, 1.0],
        );
        y += line_height;
    }
}

/// Bottom-left player HUD: minerals, queue, production progress, buildings and
/// the hotkey hint.
pub(super) fn draw_game_hud(
    game: &Game,
    renderer: &mut Renderer,
    assets: &Assets,
    camera: &Camera2D,
    w: f32,
    h: f32,
    cache: &mut HudCache,
) {
    let resources = game.resources(PLAYER_TEAM);
    let production = game
        .production_progress(PLAYER_TEAM)
        .map(|order| (order.kind, order.remaining));
    let (status, production) = cache.hud(
        resources.minerals,
        game.queue_len(PLAYER_TEAM),
        game.building_count(PLAYER_TEAM),
        production,
    );
    let hint = "1 INFANTRY  2 TANK  ESC PAUSE";

    ui::text(
        renderer,
        assets,
        camera,
        w,
        h,
        8.0,
        h - 62.0,
        2.0,
        status,
        [1.0, 0.92, 0.6, 1.0],
    );
    ui::text(
        renderer,
        assets,
        camera,
        w,
        h,
        8.0,
        h - 40.0,
        1.7,
        production,
        [0.7, 0.95, 1.0, 1.0],
    );
    ui::text(
        renderer,
        assets,
        camera,
        w,
        h,
        8.0,
        h - 20.0,
        1.4,
        hint,
        [0.75, 0.8, 0.85, 1.0],
    );
}

/// Centred banner shown while a recorded match is being played back.
pub(super) fn draw_replay_banner(
    renderer: &mut Renderer,
    assets: &Assets,
    camera: &Camera2D,
    w: f32,
    h: f32,
) {
    let label = "REPLAY  ESC EXIT";
    let scale = 2.0;
    let x = (w - ui::text_width(label, scale)) * 0.5;
    ui::text(
        renderer,
        assets,
        camera,
        w,
        h,
        x,
        8.0,
        scale,
        label,
        [1.0, 0.85, 0.35, 1.0],
    );
}

fn unit_label(kind: UnitKind) -> &'static str {
    match kind {
        UnitKind::Infantry => "INF",
        UnitKind::Tank => "TANK",
    }
}
