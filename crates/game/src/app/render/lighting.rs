//! Lighting policy for the RTS scene.

use notmacro_engine::prelude::PointLight;
use notmacro_game::world::{BuildingKind, Game};

use super::super::TILE;
use super::team_color;

/// Scene lighting policy: which lights exist and the ambient level.
///
/// This is **game policy, not engine mechanism**. The engine only accumulates
/// the lights it is handed; replace or delete this function to choose your own
/// (or call `LightMap::set_enabled(false)`). Positions are world pixels
/// (Y-down), matching [`Camera2D`](notmacro_engine::prelude::Camera2D), and
/// nothing here touches simulation state.
pub(crate) fn scene_lights(game: &Game) -> (Vec<PointLight>, [f32; 3]) {
    const AMBIENT: [f32; 3] = [0.5, 0.52, 0.62];
    // Presentation-only fraction between the last two fixed ticks.
    let alpha = game.interpolation_alpha();
    let mut lights = Vec::new();
    game.for_each_building_interpolated(alpha, |b| {
        let x = b.x * TILE + TILE * 0.5;
        let y = b.y * TILE + TILE * 0.5;
        let (radius, color, intensity) = match b.kind {
            BuildingKind::Hq => (TILE * 7.0, [1.0, 0.72, 0.38], 1.4),
            BuildingKind::Barracks => (TILE * 4.5, [0.4, 0.7, 1.0], 1.0),
        };
        lights.push(PointLight::new([x, y], radius, color, intensity));
    });
    game.for_each_sprite_interpolated(alpha, |s| {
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
