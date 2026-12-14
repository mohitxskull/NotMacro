//! World rendering: culled terrain with fog, unit sprites and their overlays,
//! projectiles and the drag-selection box.

mod entities;
mod fog;
mod lighting;
mod overlays;
mod particles;
mod terrain;

use notmacro_game::world::PLAYER_TEAM;

pub(super) use entities::draw_entities;
pub(super) use lighting::scene_lights;
pub(super) use overlays::{draw_projectiles, draw_selection_box};
pub(super) use particles::{draw_particles, spawn_build_particles, spawn_event_particles};
pub(super) use terrain::draw_terrain;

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
