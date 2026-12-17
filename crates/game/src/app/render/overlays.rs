//! Projectile markers, the drag-selection box and move-order destination
//! feedback.
//!
//! Everything here is presentation only. The marquee and the destination
//! marker are submitted after lighting so they stay readable at every zoom.

use notmacro_engine::prelude::glam::Vec2;
use notmacro_engine::prelude::{Camera2D, DrawCommand, Renderer};
use notmacro_game::world::Game;

use super::super::TILE;
use super::{team_color, LAYER_OVERLAY, LAYER_PROJECTILE};

/// Ticks a destination marker stays visible after an order.
pub(super) const DESTINATION_DECAY_TICKS: u64 = 60;

/// Short-lived, presentation-only feedback for the last move order.
///
/// Lives in [`AppState`](crate::app::state::AppState) and is never read by the
/// simulation, the checksum or the replay log.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DestinationMarker {
    tile: Option<(i32, i32)>,
    attack_move: bool,
    issued_tick: u64,
}

impl DestinationMarker {
    /// Starts (or restarts) the marker for an order issued at `tick`.
    pub(crate) fn record(&mut self, x: i32, y: i32, attack_move: bool, tick: u64) {
        self.tile = Some((x, y));
        self.attack_move = attack_move;
        self.issued_tick = tick;
    }

    /// Drops the marker (restart, replay, focus change).
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Active destination as `(attack_move, x, y)` at `tick`, if any.
    pub(crate) fn active(&self, tick: u64) -> Option<(bool, i32, i32)> {
        let (x, y) = self.tile?;
        let elapsed = tick.saturating_sub(self.issued_tick);
        (elapsed < DESTINATION_DECAY_TICKS).then_some((self.attack_move, x, y))
    }

    /// Linear fade in `0.0..=1.0` at `tick`.
    pub(crate) fn alpha(&self, tick: u64) -> f32 {
        if self.tile.is_none() {
            return 0.0;
        }
        let elapsed = tick.saturating_sub(self.issued_tick);
        (1.0 - elapsed as f32 / DESTINATION_DECAY_TICKS as f32).clamp(0.0, 1.0)
    }
}

pub(crate) fn draw_projectiles(game: &Game, renderer: &mut Renderer) {
    game.for_each_visible_projectile_interpolated(game.interpolation_alpha(), |p| {
        renderer.submit(DrawCommand::Circle {
            x: p.x * TILE + TILE * 0.5,
            y: p.y * TILE + TILE * 0.5,
            radius: 3.5,
            color: team_color(p.team),
            layer: LAYER_PROJECTILE,
        });
    });
}

pub(crate) fn draw_selection_box(renderer: &mut Renderer, start: Vec2, end: Vec2) {
    let min = start.min(end);
    let max = start.max(end);
    let color = [0.35, 1.0, 0.45, 0.9];
    renderer.submit(DrawCommand::Rect {
        x: (min.x + max.x) * 0.5,
        y: (min.y + max.y) * 0.5,
        w: max.x - min.x,
        h: max.y - min.y,
        rotation: 0.0,
        color: [0.35, 1.0, 0.45, 0.08],
        layer: LAYER_OVERLAY,
    });
    for (x1, y1, x2, y2) in [
        (min.x, min.y, max.x, min.y),
        (max.x, min.y, max.x, max.y),
        (max.x, max.y, min.x, max.y),
        (min.x, max.y, min.x, min.y),
    ] {
        renderer.submit(DrawCommand::Line {
            x1,
            y1,
            x2,
            y2,
            thickness: 2.0,
            color,
            layer: LAYER_OVERLAY,
        });
    }
}

/// Draws the unlit placement ghost for the active build mode.
///
/// `valid` mirrors the simulation's own checks (bounds, occupancy, cost), so
/// the green tile never promises a placement the command would reject.
pub(crate) fn draw_build_ghost(renderer: &mut Renderer, x: i32, y: i32, valid: bool) {
    let color = if valid {
        [0.35, 1.0, 0.45, 0.30]
    } else {
        [1.0, 0.35, 0.30, 0.30]
    };
    let edge = if valid {
        [0.35, 1.0, 0.45, 0.95]
    } else {
        [1.0, 0.35, 0.30, 0.95]
    };
    let cx = x as f32 * TILE + TILE * 0.5;
    let cy = y as f32 * TILE + TILE * 0.5;
    renderer.submit(DrawCommand::Rect {
        x: cx,
        y: cy,
        w: TILE,
        h: TILE,
        rotation: 0.0,
        color,
        layer: LAYER_OVERLAY,
    });
    let half = TILE * 0.5;
    for (x1, y1, x2, y2) in [
        (cx - half, cy - half, cx + half, cy - half),
        (cx + half, cy - half, cx + half, cy + half),
        (cx + half, cy + half, cx - half, cy + half),
        (cx - half, cy + half, cx - half, cy - half),
    ] {
        renderer.submit(DrawCommand::Line {
            x1,
            y1,
            x2,
            y2,
            thickness: 2.0,
            color: edge,
            layer: LAYER_OVERLAY,
        });
    }
}

/// Draws the unlit destination diamond for the last move/attack-move order.
pub(crate) fn draw_destination_marker(
    marker: &DestinationMarker,
    renderer: &mut Renderer,
    tick: u64,
    camera: &Camera2D,
) {
    emit_destination_marker(
        |command| renderer.submit(command),
        marker,
        tick,
        camera.effective_zoom(),
    );
}

/// Emits the destination marker commands. Pure, so decay and layering are
/// testable without a GL context.
pub(super) fn emit_destination_marker<F: FnMut(DrawCommand)>(
    mut emit: F,
    marker: &DestinationMarker,
    tick: u64,
    zoom: f32,
) {
    let Some((attack_move, x, y)) = marker.active(tick) else {
        return;
    };
    let alpha = marker.alpha(tick);
    if alpha <= 0.0 {
        return;
    }
    let zoom = zoom.max(1.0e-4);
    let cx = x as f32 * TILE + TILE * 0.5;
    let cy = y as f32 * TILE + TILE * 0.5;
    let color = if attack_move {
        [1.0, 0.45, 0.28, alpha]
    } else {
        [0.4, 1.0, 0.55, alpha]
    };
    let half = (9.0 / zoom).max(4.0);
    let thickness = (2.0 / zoom).max(1.0);
    let edges = [
        (cx, cy - half, cx + half, cy),
        (cx + half, cy, cx, cy + half),
        (cx, cy + half, cx - half, cy),
        (cx - half, cy, cx, cy - half),
    ];
    for (x1, y1, x2, y2) in edges {
        emit(DrawCommand::Line {
            x1,
            y1,
            x2,
            y2,
            thickness,
            color,
            layer: LAYER_OVERLAY,
        });
    }
    emit(DrawCommand::Circle {
        x: cx,
        y: cy,
        radius: (2.0 / zoom).max(1.0),
        color,
        layer: LAYER_OVERLAY,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destination_marker_decays_over_its_lifetime() {
        let mut marker = DestinationMarker::default();
        marker.record(7, 9, false, 100);
        assert_eq!(marker.active(100), Some((false, 7, 9)));
        assert_eq!(
            marker.active(100 + DESTINATION_DECAY_TICKS - 1),
            Some((false, 7, 9))
        );
        assert_eq!(marker.active(100 + DESTINATION_DECAY_TICKS), None);
        assert!(marker.alpha(100) > marker.alpha(130));
        assert_eq!(marker.alpha(100 + DESTINATION_DECAY_TICKS), 0.0);
    }

    #[test]
    fn destination_marker_keeps_the_attack_move_flag() {
        let mut marker = DestinationMarker::default();
        marker.record(1, 2, true, 0);
        assert_eq!(marker.active(0), Some((true, 1, 2)));
        marker.record(3, 4, false, 0);
        assert_eq!(marker.active(0), Some((false, 3, 4)));
        marker.clear();
        assert_eq!(marker.active(0), None);
    }

    #[test]
    fn destination_marker_uses_the_unlit_overlay_layer_and_stops_after_decay() {
        let mut marker = DestinationMarker::default();
        marker.record(5, 6, true, 10);
        let mut layers = Vec::new();
        emit_destination_marker(|command| layers.push(command.layer()), &marker, 10, 0.25);
        assert!(!layers.is_empty());
        assert!(layers.iter().all(|layer| *layer == LAYER_OVERLAY));

        let mut after = 0;
        emit_destination_marker(|_| after += 1, &marker, 10 + DESTINATION_DECAY_TICKS, 0.25);
        assert_eq!(after, 0, "an expired marker must submit nothing");
    }
}
