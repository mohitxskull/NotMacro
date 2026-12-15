//! Incremental fog maintenance and the full recompute fallback.

use notmacro_engine::prelude::EntityHandle as Entity;
use notmacro_engine::prelude::{Ecs, Position};

use super::super::buildings::Building;
use super::super::map::{in_bounds, tile_index};
use super::super::scratch::{FogCacheEntry, Scratch};
use super::super::units::PLAYER_TEAM;
use super::super::{Game, Team, UnitKind};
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

/// Collects the current player-team vision sources, sorted by entity id.
fn collect_eyes(ecs: &Ecs, out: &mut Vec<(Entity, Position)>) {
    out.clear();
    out.extend(
        ecs.query::<(Entity, &Position, &Team, &UnitKind)>()
            .iter()
            .filter(|(_, _, team, _)| team.0 == PLAYER_TEAM)
            .map(|(entity, pos, _, _)| (entity, *pos)),
    );
    out.sort_unstable_by_key(|(entity, _)| entity.to_bits().get());
}

/// Collects the sorted, deduped tiles occupied by buildings.
fn collect_buildings(ecs: &Ecs, out: &mut Vec<(i32, i32)>) {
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
    /// diffing the remembered eye map against the ECS, so every source of
    /// position change is handled by the same hook. Building occluders are
    /// diffed too: when they change, every eye's sight may have changed and the
    /// grid is rebuilt.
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
            fog_eyes,
            fog_current,
            fog_stale,
            fog_counts,
            fog_buildings,
            fog_visible_tiles,
            fog_cache,
            fog_cache_tiles,
            fog_cache_epoch,
            ..
        } = scratch;
        let opaque = occluder(&world.tiles, fog_buildings);

        collect_eyes(ecs, fog_current);

        // Eyes that disappeared or moved: remove their old visible set first.
        // `fog_eyes` is a sorted `Vec`, so this diff is allocation-free; the
        // refcount updates commute, so the order of removals is irrelevant.
        fog_stale.clear();
        for &(entity, pos) in fog_eyes.iter() {
            let key = entity.to_bits().get();
            let current = fog_current
                .binary_search_by_key(&key, |(entity, _)| entity.to_bits().get())
                .ok()
                .map(|index| fog_current[index].1);
            if current != Some(pos) {
                fog_stale.push((entity, pos));
            }
        }
        for &(_, pos) in fog_stale.iter() {
            // The old visible set is almost always still cached: reuse it
            // instead of shadowcasting the same eye a second time.
            if let Some(tile) = eye_tile(pos) {
                if let Some((start, len)) = cache_lookup(&fog_cache[tile], *fog_cache_epoch) {
                    apply_tiles(
                        cached_tiles(fog_cache_tiles, start, len),
                        false,
                        fog_counts,
                        &mut world.visible,
                        &mut world.explored,
                    );
                    continue;
                }
            }
            collect_visible_tiles(pos, VISION, &opaque, fog_visible_tiles);
            apply_tiles(
                fog_visible_tiles.iter().copied(),
                false,
                fog_counts,
                &mut world.visible,
                &mut world.explored,
            );
            if let Some(tile) = eye_tile(pos) {
                cache_store(
                    fog_cache,
                    fog_cache_tiles,
                    *fog_cache_epoch,
                    tile,
                    fog_visible_tiles,
                );
            }
        }

        // New or moved eyes: add their visible set at the current position.
        for &(entity, pos) in fog_current.iter() {
            let key = entity.to_bits().get();
            let known = fog_eyes
                .binary_search_by_key(&key, |(entity, _)| entity.to_bits().get())
                .ok()
                .map(|index| fog_eyes[index].1);
            if known == Some(pos) {
                continue;
            }
            if let Some(tile) = eye_tile(pos) {
                if let Some((start, len)) = cache_lookup(&fog_cache[tile], *fog_cache_epoch) {
                    apply_tiles(
                        cached_tiles(fog_cache_tiles, start, len),
                        true,
                        fog_counts,
                        &mut world.visible,
                        &mut world.explored,
                    );
                    continue;
                }
            }
            collect_visible_tiles(pos, VISION, &opaque, fog_visible_tiles);
            apply_tiles(
                fog_visible_tiles.iter().copied(),
                true,
                fog_counts,
                &mut world.visible,
                &mut world.explored,
            );
            if let Some(tile) = eye_tile(pos) {
                cache_store(
                    fog_cache,
                    fog_cache_tiles,
                    *fog_cache_epoch,
                    tile,
                    fog_visible_tiles,
                );
            }
        }

        // Every current eye now holds its current position.
        fog_eyes.clear();
        fog_eyes.extend_from_slice(&fog_current[..]);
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
            fog_eyes,
            fog_current,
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
        fog_eyes.clear();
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
        collect_eyes(ecs, fog_current);
        for &(_, pos) in fog_current.iter() {
            if let Some(tile) = eye_tile(pos) {
                if let Some((start, len)) = cache_lookup(&fog_cache[tile], *fog_cache_epoch) {
                    apply_tiles(
                        cached_tiles(fog_cache_tiles, start, len),
                        true,
                        fog_counts,
                        fog_visible_next,
                        &mut world.explored,
                    );
                    continue;
                }
            }
            collect_visible_tiles(pos, VISION, &opaque, fog_visible_tiles);
            apply_tiles(
                fog_visible_tiles.iter().copied(),
                true,
                fog_counts,
                fog_visible_next,
                &mut world.explored,
            );
            if let Some(tile) = eye_tile(pos) {
                cache_store(
                    fog_cache,
                    fog_cache_tiles,
                    *fog_cache_epoch,
                    tile,
                    fog_visible_tiles,
                );
            }
        }
        fog_eyes.clear();
        fog_eyes.extend_from_slice(&fog_current[..]);
        std::mem::swap(&mut world.visible, fog_visible_next);

        fog_buildings_prev.clear();
        fog_buildings_prev.extend_from_slice(fog_buildings);
    }
}
