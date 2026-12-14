//! World rendering: culled terrain with fog, unit sprites and their overlays,
//! projectiles and the drag-selection box.

use notmacro_engine::glam::Vec2;
use notmacro_engine::renderer::{Camera2D, DrawCommand, Renderer};
use notmacro_game::world::UnitKind;
use notmacro_game::world::{BuildingKind, Game, TileKind, MAP_H, MAP_W, PLAYER_TEAM};

use super::assets::Assets;
use super::TILE;

// Draw layers (painter's order).
const LAYER_TERRAIN: i32 = 0;
const LAYER_BUILDING: i32 = 5;
const LAYER_SPRITE: i32 = 10;
const LAYER_PROJECTILE: i32 = 20;
const LAYER_OVERLAY: i32 = 30;
pub(super) const LAYER_UI: i32 = 100;

fn team_color(team: u8) -> [f32; 4] {
    if team == PLAYER_TEAM {
        [0.55, 0.75, 1.0, 1.0]
    } else {
        [1.0, 0.55, 0.55, 1.0]
    }
}

pub(super) fn draw_terrain(
    game: &Game,
    renderer: &mut Renderer,
    assets: &Assets,
    camera: &Camera2D,
    w: f32,
    h: f32,
) {
    let atlas = assets.atlas_handle();
    let zoom = camera.zoom.max(1e-4);
    let half_w = w * 0.5 / zoom;
    let half_h = h * 0.5 / zoom;

    let min_x = (((camera.position.x - half_w) / TILE).floor() as i32).clamp(0, MAP_W - 1);
    let max_x = (((camera.position.x + half_w) / TILE).ceil() as i32).clamp(0, MAP_W - 1);
    let min_y = (((camera.position.y - half_h) / TILE).floor() as i32).clamp(0, MAP_H - 1);
    let max_y = (((camera.position.y + half_h) / TILE).ceil() as i32).clamp(0, MAP_H - 1);

    for ty in min_y..=max_y {
        for tx in min_x..=max_x {
            let cx = tx as f32 * TILE + TILE * 0.5;
            let cy = ty as f32 * TILE + TILE * 0.5;

            if !game.is_explored(tx, ty) {
                // Unexplored: opaque black, terrain is not even submitted.
                renderer.submit(DrawCommand::Rect {
                    x: cx,
                    y: cy,
                    w: TILE,
                    h: TILE,
                    rotation: 0.0,
                    color: [0.0, 0.0, 0.0, 1.0],
                    layer: LAYER_UI,
                });
                continue;
            }

            let uv = match game.tile_at(tx, ty) {
                TileKind::Grass => assets.grass,
                TileKind::Dirt => assets.dirt,
                TileKind::Road => assets.road,
            };
            renderer.submit(DrawCommand::Sprite {
                texture: atlas,
                x: cx,
                y: cy,
                w: TILE,
                h: TILE,
                rotation: 0.0,
                color: [1.0, 1.0, 1.0, 1.0],
                uv: uv.as_array(),
                layer: LAYER_TERRAIN,
            });

            if !game.is_visible(tx, ty) {
                // Explored but out of sight: dim memory tint.
                renderer.submit(DrawCommand::Rect {
                    x: cx,
                    y: cy,
                    w: TILE,
                    h: TILE,
                    rotation: 0.0,
                    color: [0.25, 0.25, 0.3, 0.85],
                    layer: LAYER_UI,
                });
            }
        }
    }
}

pub(super) fn draw_buildings(game: &Game, renderer: &mut Renderer, camera: &Camera2D) {
    let lod = camera.lod();
    game.for_each_building(|b| {
        let x = b.x * TILE + TILE * 0.5;
        let y = b.y * TILE + TILE * 0.5;
        let (w, h) = match b.kind {
            BuildingKind::Hq => (TILE * 2.4, TILE * 2.4),
            BuildingKind::Barracks => (TILE * 1.7, TILE * 1.7),
        };
        let tint = team_color(b.team);
        let body = [tint[0] * 0.45, tint[1] * 0.45, tint[2] * 0.45, 1.0];

        // Ground shadow (medium detail: dropped when fully zoomed out).
        if DrawCommand::visible_at_lod(lod, 1) {
            renderer.submit(DrawCommand::Rect {
                x: x + 3.0,
                y: y + 4.0,
                w,
                h,
                rotation: 0.0,
                color: [0.0, 0.0, 0.0, 0.45],
                layer: LAYER_BUILDING,
            });
        }
        // Body.
        renderer.submit(DrawCommand::Rect {
            x,
            y,
            w,
            h,
            rotation: 0.0,
            color: body,
            layer: LAYER_BUILDING,
        });
        // Roof highlight and team stripe.
        renderer.submit(DrawCommand::Rect {
            x,
            y: y - h * 0.18,
            w: w * 0.72,
            h: h * 0.36,
            rotation: 0.0,
            color: tint,
            layer: LAYER_BUILDING + 1,
        });
        renderer.submit(DrawCommand::Rect {
            x,
            y: y + h * 0.30,
            w: w * 0.8,
            h: 3.0,
            rotation: 0.0,
            color: tint,
            layer: LAYER_BUILDING + 1,
        });

        // Health bars are the finest overlay detail: only at full LOD.
        if b.health < 1.0 && DrawCommand::visible_at_lod(lod, 2) {
            let frac = b.health.clamp(0.0, 1.0);
            let bar_w = w * 0.9;
            let bar_y = y - h * 0.5 - 6.0;
            renderer.submit(DrawCommand::Rect {
                x,
                y: bar_y,
                w: bar_w,
                h: 4.0,
                rotation: 0.0,
                color: [0.05, 0.05, 0.05, 0.9],
                layer: LAYER_OVERLAY,
            });
            renderer.submit(DrawCommand::Rect {
                x: x - bar_w * 0.5 + bar_w * frac * 0.5,
                y: bar_y,
                w: bar_w * frac,
                h: 4.0,
                rotation: 0.0,
                color: [0.95, 0.55, 0.25, 1.0],
                layer: LAYER_OVERLAY,
            });
        }
    });
}

pub(super) fn draw_units(game: &Game, renderer: &mut Renderer, assets: &Assets, camera: &Camera2D) {
    let atlas = assets.atlas_handle();
    let lod = camera.lod();
    game.for_each_sprite(|s| {
        let x = s.x * TILE + TILE * 0.5;
        let y = s.y * TILE + TILE * 0.5;
        let (uv, size) = match s.kind {
            UnitKind::Infantry => (assets.infantry, 20.0),
            UnitKind::Tank => (assets.tank, 28.0),
        };

        renderer.submit(DrawCommand::Sprite {
            texture: atlas,
            x,
            y,
            w: size,
            h: size,
            rotation: 0.0,
            color: team_color(s.team),
            uv: uv.as_array(),
            layer: LAYER_SPRITE,
        });

        if s.selected && DrawCommand::visible_at_lod(lod, 1) {
            // Soft selection glow (the circle shader alpha-masks its edge).
            renderer.submit(DrawCommand::Circle {
                x,
                y,
                radius: size * 0.8,
                color: [0.35, 1.0, 0.45, 0.30],
                layer: LAYER_OVERLAY,
            });
        }

        if s.health < 1.0 && DrawCommand::visible_at_lod(lod, 2) {
            let frac = s.health.clamp(0.0, 1.0);
            let bar_w = 22.0;
            let bar_h = 4.0;
            let bar_y = y - size * 0.6 - 6.0;
            renderer.submit(DrawCommand::Rect {
                x,
                y: bar_y,
                w: bar_w,
                h: bar_h,
                rotation: 0.0,
                color: [0.05, 0.05, 0.05, 0.9],
                layer: LAYER_OVERLAY,
            });
            let color = if frac > 0.5 {
                [0.3, 0.9, 0.3, 1.0]
            } else {
                [0.95, 0.4, 0.2, 1.0]
            };
            renderer.submit(DrawCommand::Rect {
                x: x - bar_w * 0.5 + bar_w * frac * 0.5,
                y: bar_y,
                w: bar_w * frac,
                h: bar_h,
                rotation: 0.0,
                color,
                layer: LAYER_OVERLAY,
            });
        }
    });
}

pub(super) fn draw_projectiles(game: &Game, renderer: &mut Renderer) {
    game.for_each_projectile(|p| {
        renderer.submit(DrawCommand::Circle {
            x: p.x * TILE + TILE * 0.5,
            y: p.y * TILE + TILE * 0.5,
            radius: 3.5,
            color: team_color(p.team),
            layer: LAYER_PROJECTILE,
        });
    });
}

pub(super) fn draw_selection_box(renderer: &mut Renderer, start: Vec2, end: Vec2) {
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
