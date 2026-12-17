//! Bitmap-font overlays: the in-game HUD and the debug stats panel.

use notmacro_engine::prelude::{Camera2D, Renderer, Sample, Vec2};
use notmacro_game::world::UnitKind;
use notmacro_game::world::{unit_cost, Game, MAX_QUEUE, PLAYER_TEAM};

use super::assets::Assets;
use super::state::{BuildMode, QueueNote};
use super::ui;

/// Inputs that determine the bottom-left HUD text.
///
/// Doubles as the cache key: two frames with equal inputs reuse the formatted
/// strings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HudInputs {
    minerals: i32,
    queue: usize,
    buildings: usize,
    barracks: usize,
    production: Option<(UnitKind, u32)>,
    selected: usize,
    order: Option<(bool, i32, i32)>,
    queue_note: Option<QueueNote>,
    build_mode: Option<BuildMode>,
}

/// Presentation feedback for the current frame, gathered by the draw pass.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct HudFeedback {
    /// Active move/attack-move destination as `(attack_move, x, y)`.
    pub(super) order: Option<(bool, i32, i32)>,
    /// Short-lived production acknowledgment.
    pub(super) queue_note: Option<QueueNote>,
    /// Active building-placement mode, for the hint line.
    pub(super) build_mode: Option<BuildMode>,
}

/// Live counters shown in the top-left debug overlay.
#[derive(Clone, Copy, Debug)]
pub(super) struct HudStats {
    pub(super) fps: f32,
    pub(super) units: usize,
    pub(super) tick: u64,
    pub(super) projectiles: usize,
    pub(super) zoom: f32,
}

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
    hud_key: Option<HudInputs>,
    hud_status: String,
    hud_production: String,
    hud_order: String,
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

    fn hud(&mut self, inputs: HudInputs) -> (&str, &str, &str) {
        if self.hud_key != Some(inputs) {
            self.hud_key = Some(inputs);
            let HudInputs {
                minerals,
                queue,
                buildings,
                barracks,
                production,
                selected,
                order,
                queue_note,
                build_mode: _,
            } = inputs;
            self.hud_status = format!(
                "MIN: {minerals}  QUEUE: {queue}/{MAX_QUEUE}  BLD: {buildings}  SEL: {selected}"
            );
            // The blocked state is derived from the same authoritative queue
            // and building counts, never from extra hashed state.
            let blocked = if barracks == 0 {
                "  BARRACKS REQUIRED"
            } else if queue >= MAX_QUEUE {
                "  QUEUE FULL"
            } else {
                ""
            };
            let production_line = match production {
                Some((kind, remaining)) => format!(
                    "PROD: {} {}T  COST {}",
                    unit_label(kind),
                    remaining,
                    unit_cost(kind)
                ),
                None => format!(
                    "PROD: IDLE  INF {}  TANK {}",
                    unit_cost(UnitKind::Infantry),
                    unit_cost(UnitKind::Tank)
                ),
            };
            self.hud_production = format!("{production_line}{blocked}");
            self.hud_order = match (queue_note, order) {
                (Some(note), _) => note.text(),
                (None, Some((true, x, y))) => format!("ORDER: ATTACK-MOVE ({x},{y})"),
                (None, Some((false, x, y))) => format!("ORDER: MOVE ({x},{y})"),
                (None, None) => "ORDER: NONE".to_string(),
            };
        }
        (&self.hud_status, &self.hud_production, &self.hud_order)
    }
}

/// Number of currently selected units the viewer may know about.
fn selected_count(game: &Game) -> usize {
    let mut count = 0;
    game.for_each_visible_sprite_interpolated(1.0, |sprite| {
        count += usize::from(sprite.selected);
    });
    count
}

/// Draws the FPS/entity/tick stats, projectile/zoom info and the control help.
pub(super) fn draw_overlay(
    renderer: &mut Renderer,
    assets: &Assets,
    camera: &Camera2D,
    viewport: Vec2,
    stats: HudStats,
    cache: &mut HudCache,
) {
    let stats_line = cache.stats(stats.fps, stats.units, stats.tick);
    ui::text(
        renderer,
        assets,
        camera,
        viewport,
        Vec2::new(8.0, 8.0),
        ui::TextStyle::new(2.0, [1.0; 4]),
        stats_line,
    );
    let info = cache.info(stats.projectiles, stats.zoom);
    ui::text(
        renderer,
        assets,
        camera,
        viewport,
        Vec2::new(8.0, 30.0),
        ui::TextStyle::new(2.0, [0.8, 0.9, 1.0, 1.0]),
        info,
    );
    let help = "WASD PAN  ZOOM -/+ AND WHEEL  LMB SELECT  RMB MOVE  1 INF  2 TANK  ESC PAUSE  F3 DEBUG  F5 SAVE  F9 LOAD  F6 REPLAY";
    ui::text(
        renderer,
        assets,
        camera,
        viewport,
        Vec2::new(8.0, 52.0),
        ui::TextStyle::new(1.5, [0.75, 0.8, 0.85, 1.0]),
        help,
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
    let viewport = Vec2::new(w, h);

    ui::text(
        renderer,
        assets,
        camera,
        viewport,
        Vec2::new(x, y),
        ui::TextStyle::new(scale, [1.0, 0.85, 0.4, 1.0]),
        "PROFILE (ms/call)",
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
            viewport,
            Vec2::new(x, y),
            ui::TextStyle::new(scale, [0.8, 0.95, 0.85, 1.0]),
            &line,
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
    viewport: Vec2,
    cache: &mut HudCache,
    feedback: HudFeedback,
) {
    let h = viewport.y;
    let resources = game.resources(PLAYER_TEAM);
    let production = game
        .production_progress(PLAYER_TEAM)
        .map(|order| (order.kind, order.remaining));
    let (status, production, order) = cache.hud(HudInputs {
        minerals: resources.minerals(),
        queue: game.queue_len(PLAYER_TEAM),
        buildings: game.building_count(PLAYER_TEAM),
        barracks: game.barracks_count(PLAYER_TEAM),
        production,
        selected: selected_count(game),
        order: feedback.order,
        queue_note: feedback.queue_note,
        build_mode: feedback.build_mode,
    });
    let hint = match feedback.build_mode {
        Some(BuildMode::Barracks) => "BUILD BARRACKS: LMB PLACE  ESC CANCEL",
        Some(BuildMode::Hq) => "BUILD HQ: LMB PLACE  ESC CANCEL",
        None => "1 INFANTRY  2 TANK  B BUILD  C CANCEL  ESC PAUSE",
    };

    ui::text(
        renderer,
        assets,
        camera,
        viewport,
        Vec2::new(8.0, h - 84.0),
        ui::TextStyle::new(1.7, [0.85, 1.0, 0.9, 1.0]),
        order,
    );
    ui::text(
        renderer,
        assets,
        camera,
        viewport,
        Vec2::new(8.0, h - 62.0),
        ui::TextStyle::new(2.0, [1.0, 0.92, 0.6, 1.0]),
        status,
    );
    ui::text(
        renderer,
        assets,
        camera,
        viewport,
        Vec2::new(8.0, h - 40.0),
        ui::TextStyle::new(1.7, [0.7, 0.95, 1.0, 1.0]),
        production,
    );
    ui::text(
        renderer,
        assets,
        camera,
        viewport,
        Vec2::new(8.0, h - 20.0),
        ui::TextStyle::new(1.4, [0.75, 0.8, 0.85, 1.0]),
        hint,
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
        Vec2::new(w, h),
        Vec2::new(x, 8.0),
        ui::TextStyle::new(scale, [1.0, 0.85, 0.35, 1.0]),
        label,
    );
}

fn unit_label(kind: UnitKind) -> &'static str {
    match kind {
        UnitKind::Infantry => "INF",
        UnitKind::Tank => "TANK",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs(
        selected: usize,
        order: Option<(bool, i32, i32)>,
        queue_note: Option<QueueNote>,
    ) -> HudInputs {
        HudInputs {
            minerals: 100,
            queue: 0,
            buildings: 1,
            barracks: 1,
            production: None,
            selected,
            order,
            queue_note,
            build_mode: None,
        }
    }

    #[test]
    fn hud_lines_rebuild_only_when_their_inputs_change() {
        let mut cache = HudCache::default();
        let first = cache.hud(inputs(3, None, None)).0.to_string();
        let unchanged = cache.hud(inputs(3, None, None)).0.to_string();
        assert_eq!(first, unchanged, "the cached string must be reused");
        assert!(first.contains("SEL: 3"));

        let changed = cache.hud(inputs(4, None, None)).0.to_string();
        assert!(changed.contains("SEL: 4"));
        assert_ne!(first, changed, "a new selection count must rebuild");
    }

    #[test]
    fn order_line_prefers_queue_notes_and_shows_move_kind() {
        let mut cache = HudCache::default();
        let moved = cache
            .hud(inputs(1, Some((false, 7, 8)), None))
            .2
            .to_string();
        assert_eq!(moved, "ORDER: MOVE (7,8)");

        let attacked = cache.hud(inputs(1, Some((true, 7, 8)), None)).2.to_string();
        assert_eq!(attacked, "ORDER: ATTACK-MOVE (7,8)");

        let queued = cache
            .hud(inputs(1, Some((true, 7, 8)), Some(QueueNote::Accepted)))
            .2
            .to_string();
        assert_eq!(queued, "QUEUE: ACCEPTED", "a queue outcome wins the line");

        let rejected = cache
            .hud(inputs(1, None, Some(QueueNote::NeedMinerals(20))))
            .2
            .to_string();
        assert_eq!(rejected, "QUEUE: NEED 20 MINERALS");

        let idle = cache.hud(inputs(1, None, None)).2.to_string();
        assert_eq!(idle, "ORDER: NONE");
    }
}
