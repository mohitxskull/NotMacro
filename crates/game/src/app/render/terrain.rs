//! Culled terrain rendering with fog and chunk LOD.

use notmacro_engine::prelude::{Camera2D, DrawCommand, Renderer};
use notmacro_game::world::{Game, TileKind, MAP_H, MAP_W};

use super::super::assets::Assets;
use super::super::TILE;
use super::fog::{draw_fog_runs, fog_state};
use super::LAYER_TERRAIN;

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
    let zoom = camera.effective_zoom();
    let position = camera.effective_position(w, h);
    let half_w = w * 0.5 / zoom;
    let half_h = h * 0.5 / zoom;
    (
        (((position.x - half_w) / TILE).floor() as i32).clamp(0, MAP_W - 1),
        (((position.x + half_w) / TILE).ceil() as i32).clamp(0, MAP_W - 1),
        (((position.y - half_h) / TILE).floor() as i32).clamp(0, MAP_H - 1),
        (((position.y + half_h) / TILE).ceil() as i32).clamp(0, MAP_H - 1),
    )
}

pub(crate) fn draw_terrain(
    game: &Game,
    renderer: &mut Renderer,
    assets: &Assets,
    camera: &Camera2D,
    w: f32,
    h: f32,
) {
    let (min_x, max_x, min_y, max_y) = tile_bounds(camera, w, h);
    if camera.lod() >= 2 {
        // Coarse LOD: terrain is one quad per chunk. Fog is still the exact
        // per-tile pass below: averaging visibility over a chunk would expose
        // unexplored tiles whenever part of the chunk was explored.
        draw_terrain_chunks(game, renderer, min_x, max_x, min_y, max_y);
    } else {
        draw_terrain_tiles(game, renderer, assets, min_x, max_x, min_y, max_y);
    }
    // Fog is one merged pass at every zoom: adjacent tiles in the same state
    // become one quad, so fully explored/visible rows submit nothing at all.
    draw_fog_runs(game, renderer, min_x, max_x, min_y, max_y);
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

            let mut explored = 0u32;
            let mut counts = [0u32; 3];
            for ty in y0..=y1 {
                for tx in x0..=x1 {
                    if fog_state(game, tx, ty) != 2 {
                        explored += 1;
                        let index = match game.tile_at(tx, ty) {
                            TileKind::Grass => 0,
                            TileKind::Dirt => 1,
                            TileKind::Road => 2,
                        };
                        counts[index] += 1;
                    }
                }
            }

            let width = (x1 - x0 + 1) as f32 * TILE;
            let height = (y1 - y0 + 1) as f32 * TILE;
            let x = x0 as f32 * TILE + width * 0.5;
            let y = y0 as f32 * TILE + height * 0.5;

            if explored == 0 {
                // The exact fog pass paints this chunk black.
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
        }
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
}
