//! Visibility and explored grids with true line of sight.
//!
//! Visibility is maintained **incrementally** with a per-tile refcount instead
//! of clearing and stamping the whole map every tick:
//!
//! * [`Scratch::fog_eyes`](super::scratch::Scratch) remembers the stamped
//!   position of every player unit.
//! * Each tick the eye map is diffed against the ECS. Only units that moved,
//!   spawned or despawned have their old visible set removed and their new one
//!   added.
//! * [`Scratch::fog_counts`](super::scratch::Scratch) counts how many eyes see
//!   a tile, so overlapping eyes stay visible until the last one leaves.
//!   `visible[i]` is exactly `counts[i] > 0` at all times.
//! * `explored` is sticky: it is only ever set, never cleared.
//!
//! A tile is visible only when the straight line from the eye to it is not
//! blocked earlier by an occluder ([`Game::blocks_sight`]): opaque terrain
//! (forest canopies) or a building footprint. Sight is computed with recursive
//! shadowcasting (see [`los::cast_light`]) using exact integer slopes, so the
//! result is deterministic and does not depend on floating point.
//!
//! When the set of building occluders changes (a building is built or
//! destroyed) every eye's line of sight may have changed, so the incremental
//! state is discarded and [`Game::rebuild_fog`] recomputes it. That is also the
//! full-recompute fallback used at construction and after loading a save.

mod incremental;
mod los;

#[cfg(test)]
mod tests;

use notmacro_engine::prelude::Position;

use super::buildings::Building;
use super::map::{in_bounds, tile_index, tile_occludes};
use super::Game;

const VISION: i32 = 12;

impl Game {
    /// Whether a tile blocks line of sight.
    ///
    /// A tile blocks sight when it is opaque terrain (forest) or a building
    /// stands on it. Out-of-bounds coordinates never block: there is nothing
    /// behind the map edge to reveal.
    pub fn blocks_sight(&self, x: i32, y: i32) -> bool {
        if !in_bounds(x, y) {
            return false;
        }
        if tile_occludes(self.world.tiles[tile_index(x, y)]) {
            return true;
        }
        self.ecs
            .query::<(&Position, &Building)>()
            .iter()
            .any(|(pos, _)| pos.x == x && pos.y == y)
    }

    /// Whether a tile is currently revealed by player vision.
    pub fn is_visible(&self, x: i32, y: i32) -> bool {
        in_bounds(x, y) && self.world.visible[tile_index(x, y)]
    }

    /// Whether a tile has ever been revealed (persistent fog memory).
    pub fn is_explored(&self, x: i32, y: i32) -> bool {
        in_bounds(x, y) && self.world.explored[tile_index(x, y)]
    }
}
