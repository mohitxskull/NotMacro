//! Reusable stamped search buffers for component-graph path queries.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// Distance infinity for search buffers.
pub(super) const INF: u32 = u32::MAX;

/// Reusable stamped search buffers for one
/// [`ComponentGraph`](super::ComponentGraph).
///
/// `best`/`parent` are indexed by tile for the fine search and by level-0 node
/// for the coarse search; `corridor` is indexed by level-0 node. Only entries
/// whose stamp equals `search_id` are read, so nothing has to be cleared
/// between searches.
pub(super) struct PathSearch {
    pub(super) search_id: u32,
    pub(super) best: Vec<u32>,
    pub(super) best_stamp: Vec<u32>,
    pub(super) parent: Vec<u32>,
    pub(super) parent_stamp: Vec<u32>,
    pub(super) corridor: Vec<bool>,
    pub(super) corridor_stamp: Vec<u32>,
    pub(super) coarse_best: Vec<u32>,
    pub(super) coarse_best_stamp: Vec<u32>,
    pub(super) coarse_parent: Vec<u32>,
    pub(super) coarse_parent_stamp: Vec<u32>,
    pub(super) open: BinaryHeap<Reverse<(u32, u32, u32)>>,
    pub(super) path: Vec<(i32, i32)>,
}

impl PathSearch {
    /// Allocates the buffers once for a `tiles` x `nodes` graph.
    pub(super) fn new(tiles: usize, nodes: usize) -> Self {
        Self {
            search_id: 0,
            // Values are only read where the stamp matches, so the initial
            // contents do not matter.
            best: vec![0; tiles],
            best_stamp: vec![0; tiles],
            parent: vec![0; tiles],
            parent_stamp: vec![0; tiles],
            corridor: vec![false; nodes],
            corridor_stamp: vec![0; nodes],
            coarse_best: vec![0; nodes],
            coarse_best_stamp: vec![0; nodes],
            coarse_parent: vec![0; nodes],
            coarse_parent_stamp: vec![0; nodes],
            open: BinaryHeap::new(),
            path: Vec::new(),
        }
    }

    /// Advances to the next search generation and returns it.
    ///
    /// Generation `0` means "never written". After wrapping past `u32::MAX`
    /// the stamps are cleared once and generations resume at `1`, so a wrapped
    /// id can never alias a stale entry. That costs one clear every `2^32`
    /// searches, not one per search.
    pub(super) fn begin_search(&mut self) -> u32 {
        self.search_id = self.search_id.wrapping_add(1);
        if self.search_id == 0 {
            self.best_stamp.fill(0);
            self.parent_stamp.fill(0);
            self.corridor_stamp.fill(0);
            self.coarse_best_stamp.fill(0);
            self.coarse_parent_stamp.fill(0);
            self.search_id = 1;
        }
        self.search_id
    }
}

/// Value at `index` if it belongs to this search, otherwise [`INF`].
#[inline]
pub(super) fn stamped(value: &[u32], stamp: &[u32], search_id: u32, index: usize) -> u32 {
    if stamp[index] == search_id {
        value[index]
    } else {
        INF
    }
}
