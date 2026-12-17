//! Neighbour table and hierarchical path queries.

use super::ComponentGraph;
use crate::world::map::{TileKind, MAP_H, MAP_W};
use crate::world::Game;

/// Orthogonal and diagonal neighbours with 10/14 cost weights.
pub(crate) const NEIGHBORS: [(i32, i32, u32); 8] = [
    (0, -1, 10),
    (1, 0, 10),
    (0, 1, 10),
    (-1, 0, 10),
    (1, -1, 14),
    (1, 1, 14),
    (-1, 1, 14),
    (-1, -1, 14),
];

impl Game {
    /// Hierarchical path query between two tiles.
    ///
    /// Returns the tiles from `start` to `goal` inclusive, or `None` when the
    /// endpoints are blocked/out of bounds or lie in different connected
    /// components. The move system still steps along the optimal flow field;
    /// this query is the long-range reachability/route oracle.
    pub fn find_path(&self, start: (i32, i32), goal: (i32, i32)) -> Option<Vec<(i32, i32)>> {
        self.path.graph.find_path(start, goal)
    }

    /// Rebuilds the multi-level component graph from the current tilemap.
    ///
    /// The graph depends only on terrain: buildings block the placement grid
    /// (see `world::placement`) but are not baked into the component graph, so
    /// a long-range route may pass through a building tile and the movement
    /// step will refuse to enter it. It is built once in [`Game::new`]. Call
    /// this again if permanently impassable terrain is introduced.
    pub(crate) fn rebuild_path_graph(&mut self) {
        let len = self.world.tiles.len();
        // Every terrain kind is passable; impassability would be folded in here.
        let passable = vec![true; len];
        let costs: Vec<u32> = self
            .world
            .tiles
            .iter()
            .map(|tile| TileKind::from_u8(*tile).move_cost())
            .collect();
        self.path.graph = ComponentGraph::build(MAP_W, MAP_H, &passable, &costs);
    }
}
