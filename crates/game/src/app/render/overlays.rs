//! Projectile markers and the drag-selection box.

use notmacro_engine::prelude::glam::Vec2;
use notmacro_engine::prelude::{DrawCommand, Renderer};
use notmacro_game::world::Game;

use super::super::TILE;
use super::{team_color, LAYER_OVERLAY, LAYER_PROJECTILE};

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
