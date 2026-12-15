//! Incremental fog maintenance and the full recompute fallback.

use std::cell::RefCell;

use notmacro_engine::prelude::{par_for_each_deterministic, Position};

use super::super::buildings::Building;
use super::super::map::{in_bounds, tile_index};
use super::super::scratch::{FogCacheEntry, FogDisc, Scratch, StampedTable};
use super::super::units::PLAYER_TEAM;
use super::super::{Game, StableId, Team, UnitKind};
use super::cache::{apply_tiles, cache_lookup, cache_store, cached_tiles};
use super::los::{collect_visible_tiles, occluder};
use super::VISION;

/// Eyes cast per parallel batch. Bounds the staged disc memory.
const FOG_BATCH: usize = 256;
/// Above this many eyes, cast in parallel.
///
/// Below it the pool's per-job allocations and scheduling cost more than the
/// casts, and small per-tick batches must stay allocation-free. The 3,000-unit
/// slice rebuilds ~1,500 eyes, so it stays on the sequential path; the 30k
/// rung (15k eyes, or a 13k spawn burst) crosses it.
pub(super) const FOG_PARALLEL_MIN: usize = 4096;
/// Largest visible set of one eye (the full circle at [`VISION`]).
const MAX_DISC: usize = ((2 * VISION + 1) * (2 * VISION + 1)) as usize;

std::thread_local! {
    /// Per-worker line-of-sight output buffer, reused across casts.
    static LOS_SCRATCH: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

/// Cache key for an eye position, or `None` outside the map.
///
/// Out-of-bounds eyes are legal input (a corrupt save), and their visible set
/// is not the same as the clamped position's, so they are never cached.
fn eye_tile(pos: Position) -> Option<usize> {
    in_bounds(pos.x, pos.y).then(|| tile_index(pos.x, pos.y))
}

/// Bundles the fog state one eye stamp touches.
///
/// The opaque predicate borrows the tile map while `explored` borrows the
/// visibility memory of the same world; keeping them as separate fields lets
/// both live at once.
struct FogStamp<'a, F: Fn(i32, i32) -> bool> {
    opaque: &'a F,
    tiles: &'a mut Vec<usize>,
    discs: &'a mut Vec<FogDisc>,
    counts: &'a mut [u32],
    visible: &'a mut [bool],
    explored: &'a mut [bool],
    cache: &'a mut [FogCacheEntry],
    cache_tiles: &'a mut Vec<u16>,
    misses: &'a mut Vec<(Position, bool)>,
    epoch: u32,
}

impl<F: Fn(i32, i32) -> bool + Sync> FogStamp<'_, F> {
    /// Applies the cached set for `pos` if there is one, returning whether it
    /// did.
    fn apply_cached(&mut self, pos: Position, add: bool) -> bool {
        let Some(tile) = eye_tile(pos) else {
            return false;
        };
        let Some((start, len)) = cache_lookup(&self.cache[tile], self.epoch) else {
            return false;
        };
        apply_tiles(
            cached_tiles(self.cache_tiles, start, len),
            add,
            self.counts,
            self.visible,
            self.explored,
        );
        true
    }

    /// Casts, applies and caches one eye's visible set.
    fn apply_one(&mut self, pos: Position, add: bool) {
        if self.apply_cached(pos, add) {
            return;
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
            cache_store(
                self.cache,
                self.cache_tiles,
                self.epoch,
                tile,
                self.tiles.len(),
                self.tiles.iter().copied(),
            );
        }
    }

    /// Applies a whole batch, casting the eyes on the shared job pool.
    ///
    /// Only used for large batches (the initial army or a full rebuild): the
    /// pool's bookkeeping would dominate small per-tick diffs, and those must
    /// stay allocation-free.
    fn apply_many(&mut self, eyes: &[(Position, bool)]) {
        if eyes.is_empty() {
            return;
        }
        let workers = std::thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(1);
        while self.discs.len() < eyes.len().min(FOG_BATCH) {
            let mut disc = FogDisc::default();
            // The visible set can never exceed the full circle; reserving it
            // now keeps the batch free of growth allocations.
            disc.tiles.reserve(MAX_DISC);
            self.discs.push(disc);
        }

        for chunk in eyes.chunks(FOG_BATCH) {
            // Reuse cached lists first and dedup across chunks: only misses
            // need a cast. Duplicates inside one chunk may still cast twice.
            self.misses.clear();
            for &(pos, add) in chunk {
                if !self.apply_cached(pos, add) {
                    self.misses.push((pos, add));
                }
            }
            if self.misses.is_empty() {
                continue;
            }
            {
                let opaque = self.opaque;
                let misses = &self.misses;
                let discs = &mut self.discs[..misses.len()];
                par_for_each_deterministic(discs, workers, |index, disc| {
                    let pos = misses[index].0;
                    LOS_SCRATCH.with(|scratch| {
                        let mut scratch = scratch.borrow_mut();
                        collect_visible_tiles(pos, VISION, opaque, &mut scratch);
                        disc.tiles.clear();
                        disc.tiles.extend(scratch.iter().map(|&tile| {
                            debug_assert!(tile <= u16::MAX as usize, "tile index must fit u16");
                            tile as u16
                        }));
                    });
                });
            }
            for (disc, &(pos, add)) in self.discs.iter().zip(self.misses.iter()) {
                apply_tiles(
                    disc.tiles.iter().map(|&tile| tile as usize),
                    add,
                    self.counts,
                    self.visible,
                    self.explored,
                );
                if let Some(tile) = eye_tile(pos) {
                    cache_store(
                        self.cache,
                        self.cache_tiles,
                        self.epoch,
                        tile,
                        disc.tiles.len(),
                        disc.tiles.iter().map(|&tile| tile as usize),
                    );
                }
            }
        }
    }

    /// Applies a batch, choosing the parallel cast only when it pays.
    fn apply_batch(&mut self, eyes: &[(Position, bool)]) {
        if eyes.len() >= FOG_PARALLEL_MIN {
            self.apply_many(eyes);
        } else {
            for &(pos, add) in eyes {
                self.apply_one(pos, add);
            }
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
            fog_discs,
            fog_pending,
            fog_misses,
            ..
        } = scratch;
        let opaque = occluder(&world.tiles, fog_buildings);

        collect_eyes(ecs, fog_eyes_next, fog_eye_ids_next);

        let mut stamp = FogStamp {
            opaque: &opaque,
            tiles: fog_visible_tiles,
            discs: fog_discs,
            counts: fog_counts,
            visible: &mut world.visible,
            explored: &mut world.explored,
            cache: fog_cache,
            cache_tiles: fog_cache_tiles,
            misses: fog_misses,
            epoch: *fog_cache_epoch,
        };

        fog_pending.clear();
        // Eyes that disappeared or moved: remove their old visible set first.
        // Count updates commute, so the order is irrelevant to the result.
        for &id in fog_eye_ids_prev.iter() {
            let old = fog_eyes_prev.get(id as usize);
            let new = fog_eyes_next.get(id as usize);
            if old == new {
                continue;
            }
            if let Some(pos) = old {
                fog_pending.push((pos, false));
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
                fog_pending.push((pos, true));
            }
        }
        stamp.apply_batch(fog_pending);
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
    /// while restamping, so identical positions are reused across batch chunks
    /// (duplicates inside one chunk may still cast twice).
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
            fog_discs,
            fog_pending,
            fog_misses,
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
                discs: fog_discs,
                counts: fog_counts,
                visible: fog_visible_next,
                explored: &mut world.explored,
                cache: fog_cache,
                cache_tiles: fog_cache_tiles,
                misses: fog_misses,
                epoch: *fog_cache_epoch,
            };
            fog_pending.clear();
            fog_pending.extend(
                fog_eye_ids_next
                    .iter()
                    .filter_map(|&id| fog_eyes_next.get(id as usize).map(|pos| (pos, true))),
            );
            stamp.apply_batch(fog_pending);
        }
        std::mem::swap(fog_eyes_prev, fog_eyes_next);
        std::mem::swap(fog_eye_ids_prev, fog_eye_ids_next);
        std::mem::swap(&mut world.visible, fog_visible_next);

        fog_buildings_prev.clear();
        fog_buildings_prev.extend_from_slice(fog_buildings);
    }
}
