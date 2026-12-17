//! Path queries over the component hierarchy.
//!
//! Every search reuses the buffers in [`PathSearch`] (owned by the
//! [`ComponentGraph`](super::ComponentGraph)) instead of allocating and
//! zeroing whole-map `best`/`parent`/`corridor` arrays per query. Buffers are
//! generation stamped with `search_id`: an entry is only meaningful when its
//! stamp matches the current search, exactly like the flow-field cache. A
//! wrapped generation clears the stamps once and resumes at `1`.

use std::cmp::Reverse;

use super::hierarchy::BlockLevel;
use super::search::{stamped, PathSearch, INF};
use super::NONE;
use crate::world::pathfinding::NEIGHBORS;

impl super::ComponentGraph {
    /// Shortest-ish path from `start` to `goal` (inclusive), or `None` when the
    /// tiles are out of bounds, blocked or in different components.
    ///
    /// The coarse route is found by A* on the finest aggregated level; the
    /// tile route is then A* constrained to the coarse corridor. If the
    /// corridor is too tight (start and goal share a block but connect via a
    /// detour) the search is retried unconstrained, so a path is returned iff
    /// the level-0 component check says the tiles are connected.
    pub(crate) fn find_path(&self, start: (i32, i32), goal: (i32, i32)) -> Option<Vec<(i32, i32)>> {
        if !self.in_bounds(start.0, start.1) || !self.in_bounds(goal.0, goal.1) {
            return None;
        }
        let from = self.index(start.0, start.1);
        let to = self.index(goal.0, goal.1);
        if !self.is_passable(start.0, start.1) || !self.is_passable(goal.0, goal.1) {
            return None;
        }
        if from == to {
            return Some(vec![start]);
        }
        // Exact reachability: components are the ground truth at every level.
        if self.tile_component[from] != self.tile_component[to] {
            return None;
        }

        let level = self.levels.first()?;
        let start_node = level.tile_node[from];
        let goal_node = level.tile_node[to];
        let mut search = self.search.borrow_mut();
        let search_id = search.begin_search();
        if self.coarse_corridor(level, start_node, goal_node, &mut search, search_id) {
            if let Some(path) = self.fine_astar(start, goal, true, &mut search, search_id) {
                return Some(path);
            }
        }
        // Fresh generation: the corridor-constrained attempt above left `best`
        // stamps for nodes it expanded only inside the corridor. Reusing that
        // generation would make the unconstrained search treat them as already
        // settled and never expand their off-corridor neighbours.
        let fallback_id = search.begin_search();
        self.fine_astar(start, goal, false, &mut search, fallback_id)
    }

    /// A* over the aggregated level; marks a corridor of node ids.
    ///
    /// Returns whether the goal was reached (and the corridor stamped).
    fn coarse_corridor(
        &self,
        level: &BlockLevel,
        start: u32,
        goal: u32,
        search: &mut PathSearch,
        search_id: u32,
    ) -> bool {
        if start == NONE || goal == NONE {
            return false;
        }
        let PathSearch {
            coarse_best,
            coarse_best_stamp,
            coarse_parent,
            coarse_parent_stamp,
            open,
            ..
        } = search;
        open.clear();
        coarse_best[start as usize] = 0;
        coarse_best_stamp[start as usize] = search_id;
        let goal_center = level.nodes[goal as usize].center;
        open.push(Reverse((
            self.octile(level.nodes[start as usize].center, goal_center),
            0,
            start,
        )));
        while let Some(Reverse((_, cost, node))) = open.pop() {
            if cost > stamped(coarse_best, coarse_best_stamp, search_id, node as usize) {
                continue;
            }
            if node == goal {
                break;
            }
            for edge in &level.nodes[node as usize].edges {
                let next = cost.saturating_add(edge.cost);
                let target = edge.to as usize;
                if next < stamped(coarse_best, coarse_best_stamp, search_id, target) {
                    coarse_best[target] = next;
                    coarse_best_stamp[target] = search_id;
                    coarse_parent[target] = node;
                    coarse_parent_stamp[target] = search_id;
                    let estimate =
                        next.saturating_add(self.octile(level.nodes[target].center, goal_center));
                    open.push(Reverse((estimate, next, edge.to)));
                }
            }
        }
        if stamped(coarse_best, coarse_best_stamp, search_id, goal as usize) == INF {
            return false;
        }
        let PathSearch {
            corridor,
            corridor_stamp,
            coarse_parent,
            coarse_parent_stamp,
            ..
        } = search;
        let mut current = goal;
        corridor[current as usize] = true;
        corridor_stamp[current as usize] = search_id;
        while current != start {
            debug_assert_eq!(coarse_parent_stamp[current as usize], search_id);
            current = coarse_parent[current as usize];
            corridor[current as usize] = true;
            corridor_stamp[current as usize] = search_id;
        }
        true
    }

    /// A* over tiles, optionally restricted to the stamped corridor.
    fn fine_astar(
        &self,
        start: (i32, i32),
        goal: (i32, i32),
        use_corridor: bool,
        search: &mut PathSearch,
        search_id: u32,
    ) -> Option<Vec<(i32, i32)>> {
        let from = self.index(start.0, start.1);
        let to = self.index(goal.0, goal.1);
        let PathSearch {
            best,
            best_stamp,
            parent,
            parent_stamp,
            corridor,
            corridor_stamp,
            open,
            path,
            ..
        } = search;

        open.clear();
        best[from] = 0;
        best_stamp[from] = search_id;
        open.push(Reverse((self.octile(start, goal), 0, from as u32)));

        while let Some(Reverse((_, cost, index))) = open.pop() {
            let index = index as usize;
            if cost > stamped(best, best_stamp, search_id, index) {
                continue;
            }
            if index == to {
                break;
            }
            let (x, y) = self.coords(index);
            for (dx, dy, step) in NEIGHBORS {
                let nx = x + dx;
                let ny = y + dy;
                if !self.in_bounds(nx, ny) {
                    continue;
                }
                let next = self.index(nx, ny);
                if !self.passable[next] {
                    continue;
                }
                if use_corridor {
                    let node = self.levels[0].tile_node[next];
                    if node == NONE
                        || corridor_stamp[node as usize] != search_id
                        || !corridor[node as usize]
                    {
                        continue;
                    }
                }
                let next_cost = cost.saturating_add(step * self.move_cost[next]);
                if next_cost < stamped(best, best_stamp, search_id, next) {
                    best[next] = next_cost;
                    best_stamp[next] = search_id;
                    parent[next] = index as u32;
                    parent_stamp[next] = search_id;
                    let estimate = next_cost.saturating_add(self.octile(self.coords(next), goal));
                    open.push(Reverse((estimate, next_cost, next as u32)));
                }
            }
        }

        if stamped(best, best_stamp, search_id, to) == INF {
            return None;
        }
        path.clear();
        let mut current = to;
        loop {
            path.push(self.coords(current));
            if current == from {
                break;
            }
            debug_assert_eq!(parent_stamp[current], search_id);
            current = parent[current] as usize;
        }
        path.reverse();
        // The returned path is owned by the caller; keep `path`'s capacity.
        let result = path.clone();
        path.clear();
        Some(result)
    }

    /// Whether the graph has no tiles yet (the `Game::empty` placeholder
    /// before the first rebuild).
    pub(crate) fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// Level-0 component id of tile `(x, y)`, or `None` when it is out of
    /// bounds or not passable.
    ///
    /// Reachability between two tiles is exactly equality of this id (as
    /// [`Self::find_path`] checks), so a group order can precheck one
    /// representative per distinct origin component instead of running A* per
    /// unit or trusting the first member.
    pub(crate) fn component_at(&self, x: i32, y: i32) -> Option<u32> {
        if !self.in_bounds(x, y) {
            return None;
        }
        let component = self.tile_component[self.index(x, y)];
        (component != NONE).then_some(component)
    }

    /// Whether `(x, y)` is in bounds and passable.
    pub(super) fn is_passable(&self, x: i32, y: i32) -> bool {
        self.in_bounds(x, y) && self.passable[self.index(x, y)]
    }

    /// Integer octile lower bound scaled by the cheapest passable tile cost.
    fn octile(&self, a: (i32, i32), b: (i32, i32)) -> u32 {
        let dx = (a.0 - b.0).unsigned_abs();
        let dy = (a.1 - b.1).unsigned_abs();
        let (minor, major) = if dx < dy { (dx, dy) } else { (dy, dx) };
        self.min_move_cost
            .saturating_mul(10 * (major - minor) + 14 * minor)
    }

    pub(super) fn in_bounds(&self, x: i32, y: i32) -> bool {
        x >= 0 && y >= 0 && x < self.width && y < self.height
    }

    pub(super) fn index(&self, x: i32, y: i32) -> usize {
        (y as usize) * (self.width as usize) + (x as usize)
    }

    pub(super) fn coords(&self, index: usize) -> (i32, i32) {
        ((index as i32) % self.width, (index as i32) / self.width)
    }

    /// Test-only: the tile A* without a coarse corridor.
    ///
    /// On its own this is a plain optimal A*, so tests can compare it against a
    /// reference Dijkstra without depending on corridor quality.
    #[cfg(test)]
    pub(super) fn find_path_unconstrained(
        &self,
        start: (i32, i32),
        goal: (i32, i32),
    ) -> Option<Vec<(i32, i32)>> {
        if !self.is_passable(start.0, start.1) || !self.is_passable(goal.0, goal.1) {
            return None;
        }
        let mut search = self.search.borrow_mut();
        let search_id = search.begin_search();
        self.fine_astar(start, goal, false, &mut search, search_id)
    }

    // --- Test-only introspection ----------------------------------------------

    #[cfg(test)]
    pub(super) fn component_count(&self) -> usize {
        self.component_center.len()
    }

    #[cfg(test)]
    pub(super) fn level_count(&self) -> usize {
        self.levels.len()
    }

    #[cfg(test)]
    pub(super) fn node_count(&self, level: usize) -> usize {
        self.levels[level].nodes.len()
    }

    #[cfg(test)]
    pub(super) fn component_center(&self, id: u32) -> (i32, i32) {
        self.component_center[id as usize]
    }
}
