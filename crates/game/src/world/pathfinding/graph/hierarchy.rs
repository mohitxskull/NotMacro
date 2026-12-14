//! Component flood fill and aggregated level construction.

use std::cell::RefCell;
use std::collections::VecDeque;

use super::search::PathSearch;
use super::NONE;
use crate::world::pathfinding::NEIGHBORS;

/// Tiles per block at the first aggregated level (8x8).
const BLOCK_SHIFT: u32 = 3;
/// Upper bound on aggregated levels; the 256x256 map needs three.
const MAX_LEVELS: usize = 4;

/// One directed edge of a component node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Edge {
    pub(super) to: u32,
    pub(super) cost: u32,
}

/// A component node: a representative centre tile and its neighbours.
#[derive(Clone, Debug)]
pub(super) struct Node {
    pub(super) center: (i32, i32),
    pub(super) edges: Vec<Edge>,
}

/// One aggregated level of the hierarchy.
#[derive(Clone, Debug)]
pub(super) struct BlockLevel {
    /// Node id per tile (`NONE` when blocked).
    pub(super) tile_node: Vec<u32>,
    pub(super) nodes: Vec<Node>,
}

/// The complete multi-level component graph.
pub(crate) struct ComponentGraph {
    pub(super) width: i32,
    pub(super) height: i32,
    pub(super) passable: Vec<bool>,
    pub(super) move_cost: Vec<u32>,
    pub(super) min_move_cost: u32,
    /// Level-0 component id per tile (`NONE` when blocked).
    pub(super) tile_component: Vec<u32>,
    /// Representative centre tile of each level-0 component.
    pub(super) component_center: Vec<(i32, i32)>,
    /// Aggregated levels starting at 8x8 blocks.
    pub(super) levels: Vec<BlockLevel>,
    /// Reusable stamped search buffers for path queries.
    ///
    /// `RefCell` keeps [`find_path`](ComponentGraph::find_path) callable
    /// through `&self`, so the public `Game::find_path(&self, ..)` API is
    /// unchanged while queries stop allocating whole-map scratch. The buffers
    /// are scratch only: they are never hashed and never affect connectivity.
    pub(super) search: RefCell<PathSearch>,
}

impl ComponentGraph {
    /// An empty graph, used as a placeholder before the map exists.
    pub(crate) fn empty() -> Self {
        Self {
            width: 0,
            height: 0,
            passable: Vec::new(),
            move_cost: Vec::new(),
            min_move_cost: 1,
            tile_component: Vec::new(),
            component_center: Vec::new(),
            levels: Vec::new(),
            search: RefCell::new(PathSearch::new(0, 0)),
        }
    }

    /// Builds the graph from a passability mask and per-tile enter costs.
    ///
    /// # Preconditions
    ///
    /// `passable` and `costs` must both have `width * height` entries (for
    /// non-negative dimensions). This is a caller contract checked with
    /// `debug_assert!`: a violation is a programming error, not runtime input,
    /// so release builds stay free of the check while tests catch it.
    ///
    /// Costs are only read for passable tiles; the minimum passable cost is
    /// used as the heuristic scale.
    pub(crate) fn build(width: i32, height: i32, passable: &[bool], costs: &[u32]) -> Self {
        let len = (width.max(0) * height.max(0)) as usize;
        debug_assert_eq!(passable.len(), len, "passable mask must match dimensions");
        debug_assert_eq!(costs.len(), len, "cost table must match dimensions");
        let min_move_cost = passable
            .iter()
            .zip(costs)
            .filter(|(ok, _)| **ok)
            .map(|(_, cost)| *cost)
            .min()
            .unwrap_or(1)
            .max(1);
        let mut graph = Self {
            width,
            height,
            passable: passable.to_vec(),
            move_cost: costs.to_vec(),
            min_move_cost,
            tile_component: vec![NONE; len],
            component_center: Vec::new(),
            levels: Vec::new(),
            search: RefCell::new(PathSearch::new(0, 0)),
        };
        graph.build_components();
        graph.build_levels();
        let nodes = graph.levels.first().map_or(0, |level| level.nodes.len());
        graph.search = RefCell::new(PathSearch::new(len, nodes));
        graph
    }

    /// Flood-fills level-0 components in deterministic seed order.
    fn build_components(&mut self) {
        let len = self.passable.len();
        let mut queue = VecDeque::new();
        for seed in 0..len {
            if !self.passable[seed] || self.tile_component[seed] != NONE {
                continue;
            }
            let id = self.component_center.len() as u32;
            self.tile_component[seed] = id;
            self.component_center.push(self.coords(seed));
            queue.push_back(seed);
            while let Some(index) = queue.pop_front() {
                let (x, y) = self.coords(index);
                for (dx, dy, _) in NEIGHBORS {
                    let nx = x + dx;
                    let ny = y + dy;
                    if !self.in_bounds(nx, ny) {
                        continue;
                    }
                    let next = self.index(nx, ny);
                    if self.passable[next] && self.tile_component[next] == NONE {
                        self.tile_component[next] = id;
                        queue.push_back(next);
                    }
                }
            }
        }
    }

    /// Builds aggregated levels until one block covers the map.
    fn build_levels(&mut self) {
        let mut block_size = 1i32 << BLOCK_SHIFT;
        loop {
            let level = self.build_level(block_size);
            self.levels.push(level);
            let single = block_size >= self.width.max(self.height);
            if single || self.levels.len() >= MAX_LEVELS {
                break;
            }
            block_size *= 1 << BLOCK_SHIFT;
        }
    }

    /// Aggregates one level of `block_size` x `block_size` blocks.
    fn build_level(&self, block_size: i32) -> BlockLevel {
        let blocks_w = div_ceil(self.width, block_size);
        let blocks_h = div_ceil(self.height, block_size);
        let mut tile_node = vec![NONE; self.passable.len()];
        let mut nodes: Vec<Node> = Vec::new();

        // Pass 1: one node per (block, level-0 component), in row-major block
        // order and ascending component id within a block.
        for by in 0..blocks_h {
            for bx in 0..blocks_w {
                let mut components: Vec<u32> = Vec::new();
                let (x0, y0, x1, y1) = block_bounds(bx, by, block_size, self.width, self.height);
                for y in y0..y1 {
                    for x in x0..x1 {
                        let component = self.tile_component[self.index(x, y)];
                        if component != NONE && !components.contains(&component) {
                            components.push(component);
                        }
                    }
                }
                components.sort_unstable();
                for component in components {
                    let id = nodes.len() as u32;
                    let mut center = (x0, y0);
                    'find: for y in y0..y1 {
                        for x in x0..x1 {
                            let index = self.index(x, y);
                            if self.tile_component[index] == component {
                                center = (x, y);
                                break 'find;
                            }
                        }
                    }
                    nodes.push(Node {
                        center,
                        edges: Vec::new(),
                    });
                    for y in y0..y1 {
                        for x in x0..x1 {
                            let index = self.index(x, y);
                            if self.tile_component[index] == component {
                                tile_node[index] = id;
                            }
                        }
                    }
                }
            }
        }

        // Pass 2: connect nodes through adjacent passable tile pairs.
        let mut adjacency: Vec<Vec<(u32, u32)>> = vec![Vec::new(); nodes.len()];
        for y in 0..self.height {
            for x in 0..self.width {
                let index = self.index(x, y);
                let from = tile_node[index];
                if from == NONE {
                    continue;
                }
                let cost_from = self.move_cost[index];
                for (dx, dy, step) in NEIGHBORS {
                    let nx = x + dx;
                    let ny = y + dy;
                    if !self.in_bounds(nx, ny) {
                        continue;
                    }
                    let next = self.index(nx, ny);
                    let to = tile_node[next];
                    if to == NONE || to == from {
                        continue;
                    }
                    let cost = step * cost_from.min(self.move_cost[next]);
                    adjacency[from as usize].push((to, cost));
                    adjacency[to as usize].push((from, cost));
                }
            }
        }
        for (node, mut edges) in nodes.iter_mut().zip(adjacency) {
            edges.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
            edges.dedup_by(|a, b| a.0 == b.0);
            node.edges = edges
                .into_iter()
                .map(|(to, cost)| Edge { to, cost })
                .collect();
        }

        BlockLevel { tile_node, nodes }
    }
}

fn div_ceil(value: i32, divisor: i32) -> i32 {
    if value <= 0 {
        0
    } else {
        (value + divisor - 1) / divisor
    }
}

fn block_bounds(
    bx: i32,
    by: i32,
    block_size: i32,
    width: i32,
    height: i32,
) -> (i32, i32, i32, i32) {
    let x0 = bx * block_size;
    let y0 = by * block_size;
    (
        x0,
        y0,
        (x0 + block_size).min(width),
        (y0 + block_size).min(height),
    )
}
