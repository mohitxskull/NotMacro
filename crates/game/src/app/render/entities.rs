//! Unit and building sprites drawn in one depth-sorted pass.

use std::cmp::Ordering;

use notmacro_engine::prelude::{Camera2D, DrawCommand, Renderer};
use notmacro_game::world::{BuildingKind, BuildingView, Game, SpriteView, UnitKind};

use super::super::assets::Assets;
use super::super::presentation::Presentation;
use super::super::TILE;
use super::{team_color, LAYER_DEPTH, LAYER_OVERLAY};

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
pub(crate) fn draw_entities(
    game: &Game,
    renderer: &mut Renderer,
    assets: &Assets,
    camera: &Camera2D,
    presentation: &Presentation,
) {
    // Presentation-only fraction between the last two fixed ticks.
    let alpha = game.interpolation_alpha();
    let mut entries = Vec::new();
    game.for_each_visible_sprite_interpolated(alpha, |sprite| {
        let feet_y = sprite.y * TILE + TILE * 0.5 + unit_size(sprite.kind) * 0.5;
        entries.push(DepthEntry {
            key: DepthKey {
                feet_y,
                id: sprite.id,
            },
            body: DepthBody::Unit(sprite),
        });
    });
    game.for_each_visible_building_interpolated(alpha, |building| {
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
