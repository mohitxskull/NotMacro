//! Vision constants and the [`Game`] visibility queries.

use notmacro_engine::prelude::Position;

use super::super::buildings::Building;
use super::super::map::{in_bounds, tile_index, tile_occludes};
use super::super::Game;

pub(crate) const VISION: i32 = 12;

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
