//! Incremental fog maintenance and the full recompute fallback.

use notmacro_engine::prelude::EntityHandle as Entity;
use notmacro_engine::prelude::{Ecs, Position};

use super::super::buildings::Building;
use super::super::scratch::Scratch;
use super::super::units::PLAYER_TEAM;
use super::super::{Game, Team, UnitKind};
use super::los::{collect_visible_tiles, occluder};
use super::VISION;

/// Adds or removes one eye's visible set from the refcounted fog state.
///
/// On add, the tile becomes visible when the first eye sees it and is marked
/// explored. On remove, it becomes invisible only when the last eye leaves.
/// `counts`, `visible` and `explored` stay mutually consistent after every
/// call. `tiles` is the reused per-eye output buffer.
fn stamp_eye(
    eye: Position,
    add: bool,
    opaque: &impl Fn(i32, i32) -> bool,
    tiles: &mut Vec<usize>,
    counts: &mut [u32],
    visible: &mut [bool],
    explored: &mut [bool],
) {
    collect_visible_tiles(eye, VISION, opaque, tiles);
    for &index in tiles.iter() {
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
            stamp_eye(
                pos,
                false,
                &opaque,
                fog_visible_tiles,
                fog_counts,
                &mut world.visible,
                &mut world.explored,
            );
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
            stamp_eye(
                pos,
                true,
                &opaque,
                fog_visible_tiles,
                fog_counts,
                &mut world.visible,
                &mut world.explored,
            );
        }

        // Every current eye now holds its current position.
        fog_eyes.clear();
        fog_eyes.extend_from_slice(&fog_current[..]);
    }

    /// Full fog recompute: clears the refcounts and restamps every eye.
    ///
    /// `explored` stays sticky. This is the correctness fallback (and the
    /// construction/load path); after it runs the incremental state is exactly
    /// what a fresh game would have.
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
            ..
        } = scratch;
        let opaque = occluder(&world.tiles, fog_buildings);

        fog_counts.fill(0);
        fog_eyes.clear();
        // Double buffer: stamp into `fog_visible_next`, then swap it in.
        fog_visible_next.fill(false);
        collect_eyes(ecs, fog_current);
        for &(_, pos) in fog_current.iter() {
            collect_visible_tiles(pos, VISION, &opaque, fog_visible_tiles);
            for &tile in fog_visible_tiles.iter() {
                fog_counts[tile] += 1;
                fog_visible_next[tile] = true;
                world.explored[tile] = true;
            }
        }
        fog_eyes.clear();
        fog_eyes.extend_from_slice(&fog_current[..]);
        std::mem::swap(&mut world.visible, fog_visible_next);

        fog_buildings_prev.clear();
        fog_buildings_prev.extend_from_slice(fog_buildings);
    }
}
