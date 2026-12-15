//! Incremental fog maintenance and the full recompute fallback.

use notmacro_engine::prelude::Position;

use super::super::buildings::Building;
use super::super::map::{in_bounds, tile_index};
use super::super::scratch::{FogCacheEntry, Scratch, StampedTable};
use super::super::units::PLAYER_TEAM;
use super::super::{Game, StableId, Team, UnitKind};
use super::los::{collect_visible_tiles, occluder};
use super::VISION;

/// Upper bound on cached visible-tile entries (u16 tile indices).
///
/// One list is cached per eye *position*, so the worst case is bounded by the
/// map, not by the entity count. The cap keeps the memory predictable: once it
/// is reached, uncached positions simply recast.
const FOG_CACHE_TILES: usize = 4 * 1024 * 1024;

/// Cache key for an eye position, or `None` outside the map.
///
/// Out-of-bounds eyes are legal input (a corrupt save), and their visible set
/// is not the same as the clamped position's, so they are never cached.
fn eye_tile(pos: Position) -> Option<usize> {
    in_bounds(pos.x, pos.y).then(|| tile_index(pos.x, pos.y))
}

/// Adds or removes a visible set from the refcounted fog state.
///
/// On add, a tile becomes visible when the first eye sees it and is marked
/// explored. On remove, it becomes invisible only when the last eye leaves.
fn apply_tiles(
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
fn cache_lookup(entry: &FogCacheEntry, epoch: u32) -> Option<(u32, u32)> {
    (entry.stamp == epoch).then_some((entry.start, entry.len))
}

/// Iterates a cached segment as tile indices.
fn cached_tiles(arena: &[u16], start: u32, len: u32) -> impl Iterator<Item = usize> + '_ {
    arena[start as usize..(start + len) as usize]
        .iter()
        .map(|&tile| tile as usize)
}

/// Caches `tiles` for `tile`, returning its `(start, len)` segment.
///
/// Returns `None` when the arena is full; callers then just apply the list
/// without caching it.
fn cache_store(
    cache: &mut [FogCacheEntry],
    arena: &mut Vec<u16>,
    epoch: u32,
    tile: usize,
    tiles: &[usize],
) -> Option<(u32, u32)> {
    if arena.len() + tiles.len() > FOG_CACHE_TILES {
        return None;
    }
    let start = arena.len() as u32;
    arena.extend(tiles.iter().map(|&tile| {
        debug_assert!(tile <= u16::MAX as usize, "tile index must fit u16");
        tile as u16
    }));
    let len = tiles.len() as u32;
    cache[tile] = FogCacheEntry {
        stamp: epoch,
        start,
        len,
    };
    Some((start, len))
}

/// Bundles the fog state one eye stamp touches.
///
/// The opaque predicate borrows the tile map while `explored` borrows the
/// visibility memory of the same world; keeping them as separate fields lets
/// both live at once.
struct FogStamp<'a, F: Fn(i32, i32) -> bool> {
    opaque: &'a F,
    tiles: &'a mut Vec<usize>,
    counts: &'a mut [u32],
    visible: &'a mut [bool],
    explored: &'a mut [bool],
    cache: &'a mut [FogCacheEntry],
    cache_tiles: &'a mut Vec<u16>,
    epoch: u32,
}

impl<F: Fn(i32, i32) -> bool> FogStamp<'_, F> {
    /// Adds (`add`) or removes one eye's visible set.
    fn apply(&mut self, pos: Position, add: bool) {
        if let Some(tile) = eye_tile(pos) {
            if let Some((start, len)) = cache_lookup(&self.cache[tile], self.epoch) {
                apply_tiles(
                    cached_tiles(self.cache_tiles, start, len),
                    add,
                    self.counts,
                    self.visible,
                    self.explored,
                );
                return;
            }
        }
        collect_visible_tiles(pos, VISION, self.opaque, self.tiles);
        apply_tiles(
            self.tiles.iter().copied(),
            add,
            self.counts,
            self.visible,
            self.explored,
        );
        if let Some(tile) = eye_tile(pos) {
            cache_store(self.cache, self.cache_tiles, self.epoch, tile, self.tiles);
        }
    }
}

/// Collects the current player-team vision sources into a generation-stamped
/// table keyed by stable id, plus the id list that enumerates them.
fn collect_eyes(
    ecs: &notmacro_engine::prelude::Ecs,
    table: &mut StampedTable<Position>,
    ids: &mut Vec<u64>,
) {
    table.begin();
    ids.clear();
    for (stable, pos, team, _) in ecs
        .query::<(&StableId, &Position, &Team, &UnitKind)>()
        .iter()
    {
        if team.0 == PLAYER_TEAM {
            let id = stable.get();
            table.insert(id as usize, *pos);
            ids.push(id);
        }
    }
}

/// Collects the sorted, deduped tiles occupied by buildings.
fn collect_buildings(ecs: &notmacro_engine::prelude::Ecs, out: &mut Vec<(i32, i32)>) {
    out.clear();
    for (pos, _) in ecs.query::<(&Position, &Building)>().iter() {
        out.push((pos.x, pos.y));
    }
    out.sort_unstable();
    out.dedup();
}

impl Game {
    /// Applies only the eye changes since the previous tick.
    ///
    /// Movement, production spawns and cleanup despawns are all captured by
    /// diffing the remembered eye table against the ECS, so every source of
    /// position change is handled by the same hook. The table is keyed by
    /// stable id and generation-stamped, so each lookup is O(1) (no sort, no
    /// binary search). Building occluders are diffed too: when they change,
    /// every eye's sight may have changed and the grid is rebuilt.
    pub(in crate::world) fn update_fog(&mut self) {
        collect_buildings(&self.ecs, &mut self.scratch.fog_buildings);
        if self.scratch.fog_buildings != self.scratch.fog_buildings_prev {
            self.rebuild_fog();
            return;
        }

        let Self {
            ecs,
            world,
            scratch,
            ..
        } = self;
        let Scratch {
            fog_eyes_prev,
            fog_eyes_next,
            fog_eye_ids_prev,
            fog_eye_ids_next,
            fog_counts,
            fog_buildings,
            fog_visible_tiles,
            fog_cache,
            fog_cache_tiles,
            fog_cache_epoch,
            ..
        } = scratch;
        let opaque = occluder(&world.tiles, fog_buildings);

        collect_eyes(ecs, fog_eyes_next, fog_eye_ids_next);

        let mut stamp = FogStamp {
            opaque: &opaque,
            tiles: fog_visible_tiles,
            counts: fog_counts,
            visible: &mut world.visible,
            explored: &mut world.explored,
            cache: fog_cache,
            cache_tiles: fog_cache_tiles,
            epoch: *fog_cache_epoch,
        };

        // Eyes that disappeared or moved: remove their old visible set first.
        // Count updates commute, so the order is irrelevant to the result.
        for &id in fog_eye_ids_prev.iter() {
            let old = fog_eyes_prev.get(id as usize);
            let new = fog_eyes_next.get(id as usize);
            if old == new {
                continue;
            }
            if let Some(pos) = old {
                stamp.apply(pos, false);
            }
        }

        // New or moved eyes: add their visible set at the current position.
        for &id in fog_eye_ids_next.iter() {
            let old = fog_eyes_prev.get(id as usize);
            let new = fog_eyes_next.get(id as usize);
            if old == new {
                continue;
            }
            if let Some(pos) = new {
                stamp.apply(pos, true);
            }
        }
        // The current generation is now the previous one; the old table is
        // recycled by the next `collect_eyes`.
        std::mem::swap(fog_eyes_prev, fog_eyes_next);
        std::mem::swap(fog_eye_ids_prev, fog_eye_ids_next);
    }

    /// Full fog recompute: clears the refcounts and restamps every eye.
    ///
    /// `explored` stays sticky. This is the correctness fallback (and the
    /// construction/load path); after it runs the incremental state is exactly
    /// what a fresh game would have. The position cache is reset and refilled
    /// while restamping, so identical eye positions cast only once.
    pub(in crate::world) fn rebuild_fog(&mut self) {
        collect_buildings(&self.ecs, &mut self.scratch.fog_buildings);

        let Self {
            ecs,
            world,
            scratch,
            ..
        } = self;
        let Scratch {
            fog_eyes_prev,
            fog_eyes_next,
            fog_eye_ids_prev,
            fog_eye_ids_next,
            fog_buildings,
            fog_buildings_prev,
            fog_counts,
            fog_visible_tiles,
            fog_visible_next,
            fog_cache,
            fog_cache_tiles,
            fog_cache_epoch,
            ..
        } = scratch;
        let opaque = occluder(&world.tiles, fog_buildings);

        fog_counts.fill(0);
        // New generation: every cached list belongs to the old occluders.
        *fog_cache_epoch = fog_cache_epoch.wrapping_add(1);
        if *fog_cache_epoch == 0 {
            for entry in fog_cache.iter_mut() {
                entry.stamp = 0;
            }
            *fog_cache_epoch = 1;
        }
        fog_cache_tiles.clear();
        // Double buffer: stamp into `fog_visible_next`, then swap it in.
        fog_visible_next.fill(false);

        // Discard the previous eye generation: after a rebuild it is exactly
        // the current one.
        fog_eyes_prev.begin();
        fog_eye_ids_prev.clear();
        collect_eyes(ecs, fog_eyes_next, fog_eye_ids_next);

        {
            let mut stamp = FogStamp {
                opaque: &opaque,
                tiles: fog_visible_tiles,
                counts: fog_counts,
                visible: fog_visible_next,
                explored: &mut world.explored,
                cache: fog_cache,
                cache_tiles: fog_cache_tiles,
                epoch: *fog_cache_epoch,
            };
            for &id in fog_eye_ids_next.iter() {
                if let Some(pos) = fog_eyes_next.get(id as usize) {
                    stamp.apply(pos, true);
                }
            }
        }
        std::mem::swap(fog_eyes_prev, fog_eyes_next);
        std::mem::swap(fog_eye_ids_prev, fog_eye_ids_next);
        std::mem::swap(&mut world.visible, fog_visible_next);

        fog_buildings_prev.clear();
        fog_buildings_prev.extend_from_slice(fog_buildings);
    }
}
