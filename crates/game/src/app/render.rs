//! World rendering: culled terrain with fog, unit sprites and their overlays,
//! projectiles and the drag-selection box.

use std::cmp::Ordering;

use notmacro_engine::glam::Vec2;
use notmacro_engine::particles::{Emitter, ParticleShape, Particles, Range};
use notmacro_engine::renderer::{Camera2D, DrawCommand, PointLight, Renderer};
use notmacro_game::world::{
    BuildEvent, BuildingKind, BuildingView, Game, GameEvent, SpriteView, TileKind, UnitKind, MAP_H,
    MAP_W, PLAYER_TEAM,
};

use super::assets::Assets;
use super::presentation::Presentation;
use super::TILE;

// Draw layers (painter's order).
const LAYER_TERRAIN: i32 = 0;
/// Base of the depth band shared by units and buildings.
///
/// The depth pass assigns one layer per contiguous run of the same entity kind
/// in feet-Y order, so the painter's order is exact while equal-kind runs still
/// batch into one draw call.
const LAYER_DEPTH: i32 = 10;
const LAYER_PROJECTILE: i32 = 1_000_000;
/// Effects sit above units and projectiles but below overlays and UI.
const LAYER_PARTICLE: i32 = 1_000_010;
const LAYER_OVERLAY: i32 = 1_000_020;
pub(super) const LAYER_UI: i32 = 1_000_030;

fn team_color(team: u8) -> [f32; 4] {
    if team == PLAYER_TEAM {
        [0.55, 0.75, 1.0, 1.0]
    } else {
        [1.0, 0.55, 0.55, 1.0]
    }
}

/// Tiles per terrain chunk at the coarsest LOD.
const TERRAIN_CHUNK: i32 = 8;

/// Demo lighting policy: which lights exist and the ambient level.
///
/// This is **game policy, not engine mechanism**. The engine only accumulates
/// the lights it is handed; replace or delete this function to choose your own
/// (or call `LightMap::set_enabled(false)`). Positions are world pixels
/// (Y-down), matching [`Camera2D`], and nothing here touches simulation state.
pub(super) fn demo_lights(game: &Game) -> (Vec<PointLight>, [f32; 3]) {
    const AMBIENT: [f32; 3] = [0.5, 0.52, 0.62];
    let mut lights = Vec::new();
    game.for_each_building(|b| {
        let x = b.x * TILE + TILE * 0.5;
        let y = b.y * TILE + TILE * 0.5;
        let (radius, color, intensity) = match b.kind {
            BuildingKind::Hq => (TILE * 7.0, [1.0, 0.72, 0.38], 1.4),
            BuildingKind::Barracks => (TILE * 4.5, [0.4, 0.7, 1.0], 1.0),
        };
        lights.push(PointLight::new([x, y], radius, color, intensity));
    });
    game.for_each_sprite(|s| {
        if !s.selected {
            return;
        }
        let x = s.x * TILE + TILE * 0.5;
        let y = s.y * TILE + TILE * 0.5;
        let tint = team_color(s.team);
        lights.push(PointLight::new(
            [x, y],
            TILE * 2.5,
            [tint[0], tint[1], tint[2]],
            0.8,
        ));
    });
    (lights, AMBIENT)
}

// ---------------------------------------------------------------------------
// Demo particle policy
//
// This is game policy, not engine mechanism. The engine only pools and draws
// particles; these emitters and the two `spawn_*` functions decide what the
// RTS looks like. Replace or delete them freely: nothing here is part of the
// simulation or its checksum.
// ---------------------------------------------------------------------------

/// Converts a tile coordinate to the centre of that tile in world pixels.
fn tile_center(x: f32, y: f32) -> (f32, f32) {
    (x * TILE + TILE * 0.5, y * TILE + TILE * 0.5)
}

/// Infantry muzzle flash: a small, fast, warm spark.
const MUZZLE_FLASH: Emitter = Emitter {
    count: 6,
    speed: Range::new(40.0, 140.0),
    life: Range::new(0.10, 0.28),
    size: Range::new(2.0, 4.0),
    color: [1.0, 0.90, 0.50, 1.0],
    end_color: [1.0, 0.35, 0.05, 0.0],
    gravity: Vec2::new(0.0, 60.0),
    ..Emitter::DEFAULT
};

/// Tank cannon flash: a heavier version of [`MUZZLE_FLASH`].
const CANNON_FLASH: Emitter = Emitter {
    count: 14,
    speed: Range::new(60.0, 220.0),
    life: Range::new(0.15, 0.35),
    size: Range::new(3.0, 6.0),
    color: [1.0, 0.80, 0.35, 1.0],
    end_color: [0.9, 0.20, 0.05, 0.0],
    gravity: Vec2::new(0.0, 80.0),
    ..Emitter::DEFAULT
};

/// Projectile impact / building destruction: an orange fireball.
const EXPLOSION: Emitter = Emitter {
    count: 28,
    speed: Range::new(30.0, 220.0),
    life: Range::new(0.30, 0.80),
    size: Range::new(3.0, 8.0),
    color: [1.0, 0.75, 0.25, 1.0],
    end_color: [0.6, 0.10, 0.05, 0.0],
    gravity: Vec2::new(0.0, 90.0),
    drag: 2.5,
    ..Emitter::DEFAULT
};

/// Unit death: grey debris quads that tumble and fall.
const UNIT_DEBRIS: Emitter = Emitter {
    count: 14,
    speed: Range::new(20.0, 120.0),
    life: Range::new(0.30, 0.70),
    size: Range::new(2.0, 5.0),
    color: [0.80, 0.80, 0.85, 1.0],
    end_color: [0.30, 0.30, 0.35, 0.0],
    gravity: Vec2::new(0.0, 120.0),
    shape: ParticleShape::Quad,
    ..Emitter::DEFAULT
};

/// Selection acknowledgement: a small green blip.
const SELECT_BLIP: Emitter = Emitter {
    count: 8,
    speed: Range::new(10.0, 50.0),
    life: Range::new(0.15, 0.35),
    size: Range::new(1.5, 3.0),
    color: [0.40, 1.0, 0.50, 1.0],
    end_color: [0.20, 0.70, 0.30, 0.0],
    ..Emitter::DEFAULT
};

/// New unit leaves the production queue: a rising team-coloured puff.
const PRODUCTION_PUFF: Emitter = Emitter {
    count: 12,
    speed: Range::new(15.0, 70.0),
    life: Range::new(0.25, 0.55),
    size: Range::new(2.0, 4.5),
    color: [0.55, 0.80, 1.0, 1.0],
    end_color: [0.20, 0.40, 0.75, 0.0],
    gravity: Vec2::new(0.0, -40.0),
    ..Emitter::DEFAULT
};

/// Maps audio-facing [`GameEvent`]s onto particle bursts.
pub(super) fn spawn_event_particles(particles: &mut Particles, events: &[GameEvent]) {
    for event in events {
        match *event {
            GameEvent::Shoot { x, y, kind } => {
                let (px, py) = tile_center(x, y);
                let emitter = if kind == 0 {
                    &MUZZLE_FLASH
                } else {
                    &CANNON_FLASH
                };
                particles.emit(emitter, px, py);
            }
            GameEvent::Explosion { x, y } => {
                let (px, py) = tile_center(x, y);
                particles.emit(&EXPLOSION, px, py);
            }
            GameEvent::UnitDied { x, y } => {
                let (px, py) = tile_center(x, y);
                particles.emit(&UNIT_DEBRIS, px, py);
            }
            GameEvent::Select { x, y } => {
                let (px, py) = tile_center(x, y);
                particles.emit(&SELECT_BLIP, px, py);
            }
        }
    }
}

/// Maps [`BuildEvent`]s onto particle bursts.
pub(super) fn spawn_build_particles(particles: &mut Particles, events: &[BuildEvent]) {
    for event in events {
        match *event {
            BuildEvent::UnitProduced { x, y, .. } => {
                let (px, py) = tile_center(x, y);
                particles.emit(&PRODUCTION_PUFF, px, py);
            }
            BuildEvent::BuildingDestroyed { x, y, .. } => {
                let (px, py) = tile_center(x, y);
                particles.emit(&EXPLOSION, px, py);
                particles.emit(&UNIT_DEBRIS, px, py);
            }
            BuildEvent::UnitQueued { .. } | BuildEvent::InsufficientResources { .. } => {}
        }
    }
}

/// Submits the particle pool above the world and below the UI.
pub(super) fn draw_particles(particles: &Particles, renderer: &mut Renderer) {
    particles.submit(renderer, LAYER_PARTICLE);
}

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

/// Square footprint of a unit sprite, in world pixels.
fn unit_size(kind: UnitKind) -> f32 {
    match kind {
        UnitKind::Infantry => 20.0,
        UnitKind::Tank => 28.0,
    }
}

/// Footprint of a building, in world pixels.
fn building_size(kind: BuildingKind) -> (f32, f32) {
    match kind {
        BuildingKind::Hq => (TILE * 2.4, TILE * 2.4),
        BuildingKind::Barracks => (TILE * 1.7, TILE * 1.7),
    }
}

/// Sort key for the unified unit/building depth pass.
///
/// Smaller (farther/up) feet Y draws first; equal Y falls back to the stable id
/// so the order never depends on ECS iteration order.
#[derive(Clone, Copy, Debug, PartialEq)]
struct DepthKey {
    feet_y: f32,
    id: u64,
}

impl DepthKey {
    fn cmp(self, other: Self) -> Ordering {
        self.feet_y
            .total_cmp(&other.feet_y)
            .then_with(|| self.id.cmp(&other.id))
    }
}

/// One entity in the depth pass, tagged by the kind of body it draws.
#[derive(Clone, Copy)]
enum DepthBody {
    Unit(SpriteView),
    Building(BuildingView),
}

#[derive(Clone, Copy)]
struct DepthEntry {
    key: DepthKey,
    body: DepthBody,
}

impl DepthBody {
    /// Entities of the same kind share a layer and therefore a texture, so a
    /// contiguous run of one kind batches into a single draw call.
    fn kind(self) -> u8 {
        match self {
            DepthBody::Unit(_) => 0,
            DepthBody::Building(_) => 1,
        }
    }
}

/// Draws units and buildings in one depth pass, sorted far-to-near by feet Y.
///
/// Each contiguous run of one entity kind in the sorted order gets its own
/// layer, so painter's order is exact across kinds while same-kind runs still
/// batch. Terrain stays below and projectiles, particles, overlays and UI stay
/// above.
pub(super) fn draw_entities(
    game: &Game,
    renderer: &mut Renderer,
    assets: &Assets,
    camera: &Camera2D,
    presentation: &Presentation,
) {
    let mut entries = Vec::new();
    game.for_each_sprite(|sprite| {
        let feet_y = sprite.y * TILE + TILE * 0.5 + unit_size(sprite.kind) * 0.5;
        entries.push(DepthEntry {
            key: DepthKey {
                feet_y,
                id: sprite.id,
            },
            body: DepthBody::Unit(sprite),
        });
    });
    game.for_each_building(|building| {
        let (_, height) = building_size(building.kind);
        let feet_y = building.y * TILE + TILE * 0.5 + height * 0.5;
        entries.push(DepthEntry {
            key: DepthKey {
                feet_y,
                id: building.id,
            },
            body: DepthBody::Building(building),
        });
    });
    entries.sort_by(|a, b| a.key.cmp(b.key));

    let lod = camera.lod();
    let bob = presentation.bob_offset();
    let pulse = presentation.selection_strength();
    let mut layer = LAYER_DEPTH;
    let mut previous = None;
    for entry in &entries {
        let kind = entry.body.kind();
        if matches!(previous, Some(previous) if previous != kind) {
            layer += 1;
        }
        previous = Some(kind);
        match entry.body {
            DepthBody::Unit(sprite) => draw_unit(renderer, assets, sprite, lod, bob, pulse, layer),
            DepthBody::Building(building) => draw_building(renderer, building, lod, layer),
        }
    }
}

fn draw_unit(
    renderer: &mut Renderer,
    assets: &Assets,
    sprite: SpriteView,
    lod: u8,
    bob: f32,
    pulse: f32,
    layer: i32,
) {
    let x = sprite.x * TILE + TILE * 0.5;
    // Bob is a presentation-only offset: it never touches `SpriteView`.
    let y = sprite.y * TILE + TILE * 0.5 + bob;
    let size = unit_size(sprite.kind);
    let uv = match sprite.kind {
        UnitKind::Infantry => assets.infantry,
        UnitKind::Tank => assets.tank,
    };

    renderer.submit(DrawCommand::Sprite {
        texture: assets.atlas_handle(),
        x,
        y,
        w: size,
        h: size,
        rotation: 0.0,
        color: team_color(sprite.team),
        uv: uv.as_array(),
        layer,
    });

    if sprite.selected && DrawCommand::visible_at_lod(lod, 1) {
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

    if sprite.health < 1.0 && DrawCommand::visible_at_lod(lod, 2) {
        let frac = sprite.health.clamp(0.0, 1.0);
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
}

fn draw_building(renderer: &mut Renderer, building: BuildingView, lod: u8, layer: i32) {
    let x = building.x * TILE + TILE * 0.5;
    let y = building.y * TILE + TILE * 0.5;
    let (w, h) = building_size(building.kind);
    let tint = team_color(building.team);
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
            layer,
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
        layer,
    });
    // Roof highlight and team stripe.
    renderer.submit(DrawCommand::Rect {
        x,
        y: y - h * 0.18,
        w: w * 0.72,
        h: h * 0.36,
        rotation: 0.0,
        color: tint,
        layer,
    });
    renderer.submit(DrawCommand::Rect {
        x,
        y: y + h * 0.30,
        w: w * 0.8,
        h: 3.0,
        rotation: 0.0,
        color: tint,
        layer,
    });

    // Health bars are the finest overlay detail: only at full LOD.
    if building.health < 1.0 && DrawCommand::visible_at_lod(lod, 2) {
        let frac = building.health.clamp(0.0, 1.0);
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
    fn depth_keys_sort_far_to_near_with_a_stable_tie_break() {
        let mut keys = [
            DepthKey {
                feet_y: 20.0,
                id: 3,
            },
            DepthKey {
                feet_y: 10.0,
                id: 9,
            },
            DepthKey {
                feet_y: 20.0,
                id: 1,
            },
            DepthKey { feet_y: 5.0, id: 7 },
        ];
        keys.sort_by(|a, b| (*a).cmp(*b));
        // Ascending Y (far/up first); equal Y falls back to ascending id.
        assert_eq!(
            keys.iter().map(|key| key.id).collect::<Vec<_>>(),
            [7, 9, 1, 3]
        );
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
