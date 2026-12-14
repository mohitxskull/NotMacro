//! World rendering: culled terrain with fog, unit sprites and their overlays,
//! projectiles and the drag-selection box.

use notmacro_engine::glam::Vec2;
use notmacro_engine::renderer::{Camera2D, DrawCommand, Renderer};
use notmacro_game::world::UnitKind;
use notmacro_game::world::{BuildingKind, Game, TileKind, MAP_H, MAP_W, PLAYER_TEAM};

use super::assets::Assets;
use super::presentation::Presentation;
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

/// Tiles per terrain chunk at the coarsest LOD.
const TERRAIN_CHUNK: i32 = 8;

/// Minimap-style average colour of one terrain kind, used for chunk LOD.
fn terrain_color(kind: TileKind) -> [f32; 4] {
    match kind {
        TileKind::Grass => [0.28, 0.45, 0.25, 1.0],
        TileKind::Dirt => [0.49, 0.38, 0.27, 1.0],
        TileKind::Road => [0.44, 0.44, 0.46, 1.0],
    }
}

/// Dominant terrain kind of a chunk; ties keep the earliest kind (grass,
/// dirt, road), so the choice is deterministic.
fn dominant_tile(counts: [u32; 3]) -> TileKind {
    let mut best = 0;
    for index in 1..counts.len() {
        if counts[index] > counts[best] {
            best = index;
        }
    }
    match best {
        1 => TileKind::Dirt,
        2 => TileKind::Road,
        _ => TileKind::Grass,
    }
}

/// Clamped tile rectangle covered by the camera.
fn tile_bounds(camera: &Camera2D, w: f32, h: f32) -> (i32, i32, i32, i32) {
    let zoom = camera.zoom.max(1e-4);
    let half_w = w * 0.5 / zoom;
    let half_h = h * 0.5 / zoom;
    (
        (((camera.position.x - half_w) / TILE).floor() as i32).clamp(0, MAP_W - 1),
        (((camera.position.x + half_w) / TILE).ceil() as i32).clamp(0, MAP_W - 1),
        (((camera.position.y - half_h) / TILE).floor() as i32).clamp(0, MAP_H - 1),
        (((camera.position.y + half_h) / TILE).ceil() as i32).clamp(0, MAP_H - 1),
    )
}

pub(super) fn draw_terrain(
    game: &Game,
    renderer: &mut Renderer,
    assets: &Assets,
    camera: &Camera2D,
    w: f32,
    h: f32,
) {
    let (min_x, max_x, min_y, max_y) = tile_bounds(camera, w, h);
    if camera.lod() >= 2 {
        // Coarse LOD: one terrain and at most two fog quads per chunk, so the
        // submission count scales with the number of visible chunks instead
        // of the number of visible tiles.
        draw_terrain_chunks(game, renderer, min_x, max_x, min_y, max_y);
    } else {
        draw_terrain_tiles(game, renderer, assets, min_x, max_x, min_y, max_y);
        // Fog is one merged pass: adjacent tiles in the same state become one
        // quad, so fully explored/visible rows submit nothing at all.
        draw_fog_runs(game, renderer, min_x, max_x, min_y, max_y);
    }
}

fn draw_terrain_tiles(
    game: &Game,
    renderer: &mut Renderer,
    assets: &Assets,
    min_x: i32,
    max_x: i32,
    min_y: i32,
    max_y: i32,
) {
    let atlas = assets.atlas_handle();
    for ty in min_y..=max_y {
        for tx in min_x..=max_x {
            if !game.is_explored(tx, ty) {
                continue;
            }
            let uv = match game.tile_at(tx, ty) {
                TileKind::Grass => assets.grass,
                TileKind::Dirt => assets.dirt,
                TileKind::Road => assets.road,
            };
            renderer.submit(DrawCommand::Sprite {
                texture: atlas,
                x: tx as f32 * TILE + TILE * 0.5,
                y: ty as f32 * TILE + TILE * 0.5,
                w: TILE,
                h: TILE,
                rotation: 0.0,
                color: [1.0, 1.0, 1.0, 1.0],
                uv: uv.as_array(),
                layer: LAYER_TERRAIN,
            });
        }
    }
}

/// Fog state of one tile: 0 clear, 1 explored-but-out-of-sight, 2 unexplored.
fn fog_state(game: &Game, x: i32, y: i32) -> u8 {
    if !game.is_explored(x, y) {
        2
    } else if !game.is_visible(x, y) {
        1
    } else {
        0
    }
}

fn fog_color(state: u8) -> [f32; 4] {
    if state == 2 {
        [0.0, 0.0, 0.0, 1.0]
    } else {
        [0.25, 0.25, 0.3, 0.85]
    }
}

/// Splits `len` items into runs of equal state.
///
/// `state_at` reports the state of an index and `emit` receives
/// `(start, length, state)`. No allocation: the only fog pass walks one row at
/// a time and submits a quad per run.
fn for_each_run(len: i32, mut state_at: impl FnMut(i32) -> u8, mut emit: impl FnMut(i32, i32, u8)) {
    if len <= 0 {
        return;
    }
    let mut start = 0;
    let mut current = state_at(0);
    for index in 1..len {
        let state = state_at(index);
        if state != current {
            emit(start, index - start, current);
            start = index;
            current = state;
        }
    }
    emit(start, len - start, current);
}

fn draw_fog_runs(
    game: &Game,
    renderer: &mut Renderer,
    min_x: i32,
    max_x: i32,
    min_y: i32,
    max_y: i32,
) {
    let width = max_x - min_x + 1;
    for ty in min_y..=max_y {
        for_each_run(
            width,
            |offset| fog_state(game, min_x + offset, ty),
            |start, len, state| submit_fog_run(renderer, min_x + start, len, ty, state),
        );
    }
}

fn submit_fog_run(renderer: &mut Renderer, start: i32, len: i32, ty: i32, state: u8) {
    if state == 0 {
        return;
    }
    let width = len as f32 * TILE;
    renderer.submit(DrawCommand::Rect {
        x: start as f32 * TILE + width * 0.5,
        y: ty as f32 * TILE + TILE * 0.5,
        w: width,
        h: TILE,
        rotation: 0.0,
        color: fog_color(state),
        layer: LAYER_UI,
    });
}

fn draw_terrain_chunks(
    game: &Game,
    renderer: &mut Renderer,
    min_x: i32,
    max_x: i32,
    min_y: i32,
    max_y: i32,
) {
    let min_cx = min_x.div_euclid(TERRAIN_CHUNK);
    let max_cx = max_x.div_euclid(TERRAIN_CHUNK);
    let min_cy = min_y.div_euclid(TERRAIN_CHUNK);
    let max_cy = max_y.div_euclid(TERRAIN_CHUNK);

    for cy in min_cy..=max_cy {
        for cx in min_cx..=max_cx {
            let x0 = (cx * TERRAIN_CHUNK).max(min_x);
            let x1 = ((cx + 1) * TERRAIN_CHUNK - 1).min(max_x);
            let y0 = (cy * TERRAIN_CHUNK).max(min_y);
            let y1 = ((cy + 1) * TERRAIN_CHUNK - 1).min(max_y);

            let mut total = 0u32;
            let mut explored = 0u32;
            let mut visible = 0u32;
            let mut counts = [0u32; 3];
            for ty in y0..=y1 {
                for tx in x0..=x1 {
                    total += 1;
                    let state = fog_state(game, tx, ty);
                    if state != 2 {
                        explored += 1;
                        let index = match game.tile_at(tx, ty) {
                            TileKind::Grass => 0,
                            TileKind::Dirt => 1,
                            TileKind::Road => 2,
                        };
                        counts[index] += 1;
                        if state == 0 {
                            visible += 1;
                        }
                    }
                }
            }

            let width = (x1 - x0 + 1) as f32 * TILE;
            let height = (y1 - y0 + 1) as f32 * TILE;
            let x = x0 as f32 * TILE + width * 0.5;
            let y = y0 as f32 * TILE + height * 0.5;

            if explored == 0 {
                renderer.submit(DrawCommand::Rect {
                    x,
                    y,
                    w: width,
                    h: height,
                    rotation: 0.0,
                    color: [0.0, 0.0, 0.0, 1.0],
                    layer: LAYER_UI,
                });
                continue;
            }

            renderer.submit(DrawCommand::Rect {
                x,
                y,
                w: width,
                h: height,
                rotation: 0.0,
                color: terrain_color(dominant_tile(counts)),
                layer: LAYER_TERRAIN,
            });

            // Unexplored and remembered-but-hidden area as coverage-weighted
            // tints: at most two quads per chunk, still a single fog layer.
            let unexplored = total - explored;
            if unexplored > 0 {
                let alpha = unexplored as f32 / total as f32;
                renderer.submit(DrawCommand::Rect {
                    x,
                    y,
                    w: width,
                    h: height,
                    rotation: 0.0,
                    color: [0.0, 0.0, 0.0, alpha],
                    layer: LAYER_UI,
                });
            }
            let hidden = explored - visible;
            if hidden > 0 {
                let alpha = 0.85 * hidden as f32 / explored as f32;
                renderer.submit(DrawCommand::Rect {
                    x,
                    y,
                    w: width,
                    h: height,
                    rotation: 0.0,
                    color: [0.25, 0.25, 0.3, alpha],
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

pub(super) fn draw_units(
    game: &Game,
    renderer: &mut Renderer,
    assets: &Assets,
    camera: &Camera2D,
    presentation: &Presentation,
) {
    let atlas = assets.atlas_handle();
    let lod = camera.lod();
    let bob = presentation.bob_offset();
    let pulse = presentation.selection_strength();
    game.for_each_sprite(|s| {
        let x = s.x * TILE + TILE * 0.5;
        // Bob is a presentation-only offset: it never touches `SpriteView`.
        let y = s.y * TILE + TILE * 0.5 + bob;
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
            // The pulse animator drives both its radius and its alpha.
            renderer.submit(DrawCommand::Circle {
                x,
                y,
                radius: size * (0.75 + 0.10 * pulse),
                color: [0.35, 1.0, 0.45, 0.20 + 0.20 * pulse],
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dominant_tile_prefers_the_most_common_kind() {
        assert_eq!(dominant_tile([5, 1, 1]), TileKind::Grass);
        assert_eq!(dominant_tile([1, 5, 1]), TileKind::Dirt);
        assert_eq!(dominant_tile([1, 1, 5]), TileKind::Road);
    }

    #[test]
    fn dominant_tile_ties_are_deterministic() {
        // Ties keep the earliest kind, so the result never depends on map
        // iteration order.
        assert_eq!(dominant_tile([0, 0, 0]), TileKind::Grass);
        assert_eq!(dominant_tile([2, 2, 2]), TileKind::Grass);
        assert_eq!(dominant_tile([1, 1, 3]), TileKind::Road);
    }

    #[test]
    fn fog_runs_cover_every_tile_exactly_once() {
        // The run merger is the single fog pass: lengths must sum to the row
        // and adjacent equal states must be merged.
        let states = [0u8, 0, 1, 1, 1, 2, 0, 2];
        let mut runs = Vec::new();
        for_each_run(
            states.len() as i32,
            |index| states[index as usize],
            |start, len, state| runs.push((start, len, state)),
        );
        assert_eq!(
            runs,
            vec![(0, 2, 0), (2, 3, 1), (5, 1, 2), (6, 1, 0), (7, 1, 2)]
        );
        assert_eq!(
            runs.iter().map(|(_, len, _)| len).sum::<i32>(),
            states.len() as i32
        );
    }
}
