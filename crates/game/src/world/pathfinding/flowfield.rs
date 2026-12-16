//! Stamped Dijkstra flow fields and the flow cache.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

use super::NEIGHBORS;
use crate::world::map::{in_bounds, tile_index, TileKind, MAP_H, MAP_W};
use crate::world::Game;

/// Maximum number of cached flow fields.
pub(crate) const FLOW_CACHE_LIMIT: usize = 4;
/// Sentinel distance for unreached tiles.
pub(crate) const INF_DIST: u32 = u32::MAX;

/// Dijkstra distance field from one destination tile.
///
/// The destination is stored as the key in the game's flow cache, so only the
/// distances are kept here. Entries are generation stamped: `dist[i]` is only
/// meaningful when `stamp[i] == search_id`, otherwise the tile was not reached
/// by this search and reads as [`INF_DIST`]. Buffers are recycled from evicted
/// fields, so a new search never has to clear the whole map.
pub(crate) struct FlowField {
    pub(super) dist: Vec<u32>,
    pub(super) stamp: Vec<u32>,
    pub(super) search_id: u32,
}

impl FlowField {
    fn empty(len: usize) -> Self {
        Self {
            // `dist` is only read where the stamp matches, so its initial
            // contents do not matter.
            dist: vec![0; len],
            stamp: vec![0; len],
            search_id: 0,
        }
    }

    /// Advances to the next search generation and returns it.
    ///
    /// Generation `0` is reserved for "never visited", so after wrapping past
    /// `u32::MAX` the stamp array is cleared once and generations resume at
    /// `1`. That costs one full-map clear every `2^32` searches and keeps a
    /// wrapped generation from aliasing a stale stamp.
    pub(super) fn begin_search(&mut self) -> u32 {
        self.search_id = self.search_id.wrapping_add(1);
        if self.search_id == 0 {
            self.stamp.fill(0);
            self.search_id = 1;
        }
        self.search_id
    }

    /// Distance at `index`, or [`INF_DIST`] if this search did not reach it.
    pub(super) fn dist_at(&self, index: usize) -> u32 {
        if self.stamp[index] == self.search_id {
            self.dist[index]
        } else {
            INF_DIST
        }
    }
}

impl Game {
    pub(crate) fn ensure_flow(&mut self, target: (i32, i32)) {
        ensure_flow_in(
            &self.world.tiles,
            &mut self.path.flows,
            &mut self.path.order,
            target,
        );
    }

    #[cfg(test)]
    pub(super) fn compute_flow_for_test(
        &self,
        target: (i32, i32),
        recycled: Option<FlowField>,
    ) -> FlowField {
        compute_flow(&self.world.tiles, target, recycled)
    }
}

/// Ensures a flow field toward `target` is cached, recycling the least
/// recently used entry.
///
/// `flow_order` is kept least-recently-used first: a cache hit refreshes the
/// target's recency, which reduces evictions while the working set fits the
/// cache. When more destinations are active than slots exist, `flow_step`'s
/// greedy fallback keeps units moving instead of relying on the cache.
///
/// Free form so both [`Game`] and the AI's disjoint-field view can call it
/// without borrowing a whole `Game`.
pub(crate) fn ensure_flow_in(
    tiles: &[u8],
    flows: &mut BTreeMap<(i32, i32), FlowField>,
    flow_order: &mut Vec<(i32, i32)>,
    target: (i32, i32),
) {
    if flows.contains_key(&target) {
        // Cache hit: move the target to the back (most recently used).
        flow_order.retain(|&entry| entry != target);
        flow_order.push(target);
        return;
    }
    // When the cache is full, recycle the oldest field's buffers as the
    // scratch space for the new search instead of clearing a fresh map.
    let recycled = if flow_order.len() >= FLOW_CACHE_LIMIT {
        let oldest = flow_order.remove(0);
        flows.remove(&oldest)
    } else {
        None
    };
    let field = compute_flow(tiles, target, recycled);
    flows.insert(target, field);
    flow_order.push(target);
}

/// Dijkstra distance field toward `target` over `tiles`.
pub(super) fn compute_flow(
    tiles: &[u8],
    target: (i32, i32),
    recycled: Option<FlowField>,
) -> FlowField {
    let len = (MAP_W * MAP_H) as usize;
    let mut field = recycled.unwrap_or_else(|| FlowField::empty(len));
    debug_assert_eq!(field.dist.len(), len);
    let search_id = field.begin_search();

    let start = tile_index(target.0, target.1);
    field.dist[start] = 0;
    field.stamp[start] = search_id;
    let mut queue: BinaryHeap<Reverse<(u32, usize)>> = BinaryHeap::new();
    queue.push(Reverse((0, start)));

    while let Some(Reverse((cost, index))) = queue.pop() {
        if cost > field.dist_at(index) {
            continue;
        }
        let x = (index as i32) % MAP_W;
        let y = (index as i32) / MAP_W;
        for (dx, dy, step) in NEIGHBORS {
            let nx = x + dx;
            let ny = y + dy;
            if !in_bounds(nx, ny) {
                continue;
            }
            let next_index = tile_index(nx, ny);
            let enter = TileKind::from_u8(tiles[next_index]).move_cost();
            let next_cost = cost.saturating_add(step * enter);
            if field.stamp[next_index] != search_id || next_cost < field.dist[next_index] {
                field.dist[next_index] = next_cost;
                field.stamp[next_index] = search_id;
                queue.push(Reverse((next_cost, next_index)));
            }
        }
    }
    field
}
