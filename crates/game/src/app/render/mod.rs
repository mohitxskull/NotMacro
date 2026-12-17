//! World rendering: culled terrain with fog, unit sprites, projectiles,
//! particles and the unlit presentation overlays drawn after lighting.

mod entities;
mod fog;
mod lighting;
mod overlays;
mod particles;
mod terrain;
mod units;

use notmacro_game::world::PLAYER_TEAM;

pub(super) use entities::draw_entities;
pub(super) use lighting::scene_lights;
pub(super) use overlays::{
    draw_build_ghost, draw_destination_marker, draw_projectiles, draw_selection_box,
    DestinationMarker,
};
pub(super) use particles::{draw_particles, spawn_build_particles, spawn_event_particles};
pub(super) use terrain::draw_terrain;
pub(super) use units::draw_unit_overlays;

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
/// Fine world detail such as health bars: still resolved through lighting.
const LAYER_DETAIL: i32 = 1_000_020;
/// Unlit presentation overlays (selection, team markers, marquee,
/// destination feedback). Submitted after the world has been lit.
pub(super) const LAYER_OVERLAY: i32 = 1_000_030;
pub(super) const LAYER_UI: i32 = 1_000_040;

/// Body tint of a team, readable against grass, dirt and road.
fn team_color(team: u8) -> [f32; 4] {
    if team == PLAYER_TEAM {
        [0.5, 0.8, 1.0, 1.0]
    } else {
        [1.0, 0.58, 0.4, 1.0]
    }
}

/// Brighter team colour for the unlit marker drawn over each unit.
fn team_marker_color(team: u8) -> [f32; 4] {
    if team == PLAYER_TEAM {
        [0.62, 0.95, 1.0, 1.0]
    } else {
        [1.0, 0.76, 0.42, 1.0]
    }
}
