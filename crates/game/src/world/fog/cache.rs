//! The position-keyed visible-tile cache and the refcount helpers it feeds.

use super::super::scratch::FogCacheEntry;

/// Upper bound on cached visible-tile entries (u16 tile indices).
///
/// One list is cached per eye *position*, so the worst case is bounded by the
/// map, not by the entity count. The cap keeps the memory predictable: once it
/// is reached, uncached positions simply recast.
pub(super) const FOG_CACHE_TILES: usize = 4 * 1024 * 1024;

/// Adds or removes a visible set from the refcounted fog state.
///
/// On add, a tile becomes visible when the first eye sees it and is marked
/// explored. On remove, it becomes invisible only when the last eye leaves.
pub(super) fn apply_tiles(
    tiles: impl Iterator<Item = usize>,
    add: bool,
    counts: &mut [u32],
    visible: &mut [bool],
    explored: &mut [bool],
) {
    for index in tiles {
        if add {
            counts[index] += 1;
            if counts[index] == 1 {
                visible[index] = true;
            }
            explored[index] = true;
        } else {
            debug_assert!(counts[index] > 0, "fog refcount underflow");
            counts[index] -= 1;
            if counts[index] == 0 {
                visible[index] = false;
            }
        }
    }
}

/// Cached tile list of `entry`, if it belongs to the current generation.
pub(super) fn cache_lookup(entry: &FogCacheEntry, epoch: u32) -> Option<(u32, u32)> {
    (entry.stamp == epoch).then_some((entry.start, entry.len))
}

/// Iterates a cached segment as tile indices.
pub(super) fn cached_tiles(
    arena: &[u16],
    start: u32,
    len: u32,
) -> impl Iterator<Item = usize> + '_ {
    arena[start as usize..(start + len) as usize]
        .iter()
        .map(|&tile| tile as usize)
}

/// Caches `len` tiles for `tile`, returning its `(start, len)` segment.
///
/// Returns `None` when the arena is full; callers then just apply the list
/// without caching it.
pub(super) fn cache_store(
    cache: &mut [FogCacheEntry],
    arena: &mut Vec<u16>,
    epoch: u32,
    tile: usize,
    len: usize,
    tiles: impl Iterator<Item = usize>,
) -> Option<(u32, u32)> {
    if arena.len() + len > FOG_CACHE_TILES {
        return None;
    }
    let start = arena.len() as u32;
    arena.extend(tiles.map(|index| {
        debug_assert!(index <= u16::MAX as usize, "tile index must fit u16");
        index as u16
    }));
    let len = len as u32;
    cache[tile] = FogCacheEntry {
        stamp: epoch,
        start,
        len,
    };
    Some((start, len))
}
