//! Lighting policy for the RTS scene.

use notmacro_engine::prelude::PointLight;
use notmacro_game::world::{BuildingKind, Game, PLAYER_TEAM};

use super::super::TILE;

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
    // Only structures currently in sight light the scene: a remembered enemy
    // base must not glow through the fog. Selection has its own overlay pass,
    // so it no longer submits one light per selected unit.
    game.for_each_visible_building_interpolated(alpha, |b| {
        if b.team != PLAYER_TEAM && !game.is_visible(b.x as i32, b.y as i32) {
            return;
        }
        let x = b.x * TILE + TILE * 0.5;
        let y = b.y * TILE + TILE * 0.5;
        let (radius, color, intensity) = match b.kind {
            BuildingKind::Hq => (TILE * 7.0, [1.0, 0.72, 0.38], 1.4),
            BuildingKind::Barracks => (TILE * 4.5, [0.4, 0.7, 1.0], 1.0),
        };
        lights.push(PointLight::new([x, y], radius, color, intensity));
    });
    (lights, AMBIENT)
}
