//! Shared per-tile placement and reservation state.
//!
//! This module is the single source of truth for "which tiles are taken" during
//! a tick. It replaces the private grids that used to disagree: movement kept a
//! unit-only occupancy table, movement kept its own per-tick reservation stamps
//! and production kept a third occupied-tile table for its spawn search.
//!
//! One [`Placement`] records both units and buildings. A tile therefore knows
//! whether it is free for a unit, whether a building blocks it, and which
//! entity occupies it. The reservation set is generation-stamped: it is
//! released as a whole by [`Placement::begin_tick`], so a tick never has to
//! clear individual entries.
//!
//! The grid is derived state. [`Scratch`](super::scratch::Scratch) owns one and
//! rebuilds it from the ECS before each movement pass, so it is never hashed and
//! never saved.
//!
//! ## Building footprints
//!
//! [`footprint`] is the one place that says which tiles a building blocks. The
//! simulation footprint is deliberately **one tile**: the building's anchor
//! tile. Building art is larger (the renderer draws an HQ at roughly 2.5 tiles
//! and a barracks at roughly 1.7), but the overhang is purely visual. Combat
//! targeting, fog/line-of-sight and damage all already treat a building as its
//! anchor tile, so a larger simulation footprint would need matching changes
//! in those systems to stay consistent. Keeping one tile means the movement
//! grid, the spawn search, build validation, fog occluders and combat agree
//! about where a building is. The rule is still expressed per kind so a future
//! multi-tile building only has to change this function (and the systems that
//! consume it).

use notmacro_engine::prelude::Ecs;
use notmacro_engine::prelude::EntityHandle as Entity;
use notmacro_engine::prelude::Position;

use super::buildings::{Building, BuildingKind};
use super::map::{in_bounds, tile_index, MAP_H, MAP_W};
use super::scratch::TileStamps;
use super::{StableId, UnitKind};

/// Tiles blocked by a building of `kind` anchored at `(x, y)`.
///
/// The anchor is the building's [`Position`]. Both kinds currently block one
/// tile; see the module docs for why the simulation footprint is smaller than
/// the art.
pub(crate) fn footprint(kind: BuildingKind, x: i32, y: i32) -> [(i32, i32); 1] {
    match kind {
        BuildingKind::Hq => [(x, y)],
        BuildingKind::Barracks => [(x, y)],
    }
}

/// Whether any unit or building already occupies tile `(x, y)`.
///
/// Used to validate a build command before spending minerals. This is a query
/// over the ECS rather than the scratch grid, because commands run before the
/// grid is rebuilt for the tick; it still goes through [`footprint`] so
/// placement, spawn and movement cannot drift apart.
pub(crate) fn occupied_at(ecs: &Ecs, x: i32, y: i32) -> bool {
    if !in_bounds(x, y) {
        return true;
    }
    if ecs
        .query::<(&Position, &UnitKind)>()
        .iter()
        .any(|(pos, _)| pos.x == x && pos.y == y)
    {
        return true;
    }
    ecs.query::<(&Position, &Building)>()
        .iter()
        .any(|(pos, building)| {
            footprint(building.kind(), pos.x, pos.y)
                .iter()
                .any(|&(tx, ty)| tx == x && ty == y)
        })
}

/// One tile's recorded occupants.
///
/// Unit and building are separate slots so a legacy save that stacked them can
/// still be loaded and inspected: removing the unit must not erase the
/// building underneath it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Tile {
    unit: Option<Entity>,
    building: Option<Entity>,
}

/// Overlaps found while rebuilding the grid from the ECS.
///
/// A valid (current-format) world has none. They are counted rather than
/// rejected in place so the persistence layer can decide whether the world is
/// allowed to keep them (legacy saves) or must be rejected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Conflicts {
    /// Units whose tiles were already held by another unit.
    pub(crate) units_share_tile: usize,
    /// Units standing on a building tile.
    pub(crate) unit_on_building: usize,
    /// Buildings whose tiles were already held by another building.
    pub(crate) buildings_share_tile: usize,
}

impl Conflicts {
    /// Whether the world has no placement overlap at all.
    pub(crate) fn is_empty(self) -> bool {
        self == Self::default()
    }
}

/// Dense per-tile occupancy plus this tick's movement reservations.
pub(crate) struct Placement {
    tiles: Vec<Tile>,
    reserved: TileStamps,
    /// Reused sort buffers so a rebuild does not allocate in steady state.
    buildings: Vec<(StableId, Entity, Position, BuildingKind)>,
    units: Vec<(StableId, Entity, Position)>,
}

impl Placement {
    /// An empty grid covering the whole map.
    pub(crate) fn new() -> Self {
        let tiles = (MAP_W * MAP_H) as usize;
        let mut reserved = TileStamps::new(tiles);
        // Generation 0 is the "never reserved" state of the stamp array, so a
        // fresh grid would reject every claim. Start at generation 1.
        reserved.begin();
        Self {
            tiles: vec![Tile::default(); tiles],
            reserved,
            buildings: Vec::new(),
            units: Vec::new(),
        }
    }

    /// Drops every recorded occupant, keeping the allocations.
    pub(crate) fn clear(&mut self) {
        self.tiles.fill(Tile::default());
    }

    /// Starts a new tick: releases every reservation.
    pub(crate) fn begin_tick(&mut self) {
        self.reserved.begin();
    }

    /// Rebuilds the grid from the ECS and reports any overlaps.
    ///
    /// Buildings are recorded first (they are static), units second. Both are
    /// visited in ascending stable-id order, so which entity wins a contested
    /// tile does not depend on `hecs` handle allocation or archetype order.
    pub(crate) fn rebuild(&mut self, ecs: &Ecs) -> Conflicts {
        self.clear();
        let Self {
            tiles,
            buildings,
            units,
            ..
        } = self;

        buildings.clear();
        buildings.extend(
            ecs.query::<(Entity, &StableId, &Position, &Building)>()
                .iter()
                .map(|(entity, stable, pos, building)| (*stable, entity, *pos, building.kind())),
        );
        buildings.sort_unstable_by_key(|(stable, ..)| *stable);

        units.clear();
        units.extend(
            ecs.query::<(Entity, &StableId, &Position, &UnitKind)>()
                .iter()
                .map(|(entity, stable, pos, _)| (*stable, entity, *pos)),
        );
        units.sort_unstable_by_key(|(stable, ..)| *stable);

        let mut conflicts = Conflicts::default();
        for &(_, entity, pos, kind) in buildings.iter() {
            for (x, y) in footprint(kind, pos.x, pos.y) {
                if !in_bounds(x, y) {
                    continue;
                }
                let tile = &mut tiles[tile_index(x, y)];
                if tile.building.is_some() {
                    conflicts.buildings_share_tile += 1;
                }
                tile.building = Some(entity);
            }
        }
        for &(_, entity, pos) in units.iter() {
            if !in_bounds(pos.x, pos.y) {
                continue;
            }
            let tile = &mut tiles[tile_index(pos.x, pos.y)];
            if tile.unit.is_some() {
                conflicts.units_share_tile += 1;
            }
            if tile.building.is_some() {
                conflicts.unit_on_building += 1;
            }
            tile.unit = Some(entity);
        }
        conflicts
    }

    /// Records a building on every tile of its footprint.
    pub(crate) fn place_building(&mut self, entity: Entity, kind: BuildingKind, x: i32, y: i32) {
        for (tx, ty) in footprint(kind, x, y) {
            if in_bounds(tx, ty) {
                let tile = &mut self.tiles[tile_index(tx, ty)];
                debug_assert!(
                    tile.building.is_none(),
                    "two buildings placed on one tile; callers must check occupancy first"
                );
                tile.building = Some(entity);
            }
        }
    }

    /// Records a unit at `position`.
    ///
    /// Returns `false` (and leaves the tile untouched) when another unit or a
    /// building already holds it. Callers that must never stack a unit assert
    /// on the result; the initial spawn and production search a free tile
    /// first, and movement reserves one before deciding.
    pub(crate) fn place_unit(&mut self, entity: Entity, position: Position) -> bool {
        if !in_bounds(position.x, position.y) {
            return false;
        }
        let index = tile_index(position.x, position.y);
        let tile = self.tiles[index];
        if tile.building.is_some() || tile.unit.is_some_and(|other| other != entity) {
            return false;
        }
        self.tiles[index].unit = Some(entity);
        true
    }

    /// Removes `entity` from `position` if it is the recorded unit there.
    pub(crate) fn remove_unit(&mut self, entity: Entity, position: Position) {
        if !in_bounds(position.x, position.y) {
            return;
        }
        let tile = &mut self.tiles[tile_index(position.x, position.y)];
        if tile.unit == Some(entity) {
            tile.unit = None;
        }
    }

    /// Whether a unit may stand on `(x, y)`: in bounds, no unit, no building.
    pub(crate) fn is_free_for_unit(&self, x: i32, y: i32) -> bool {
        in_bounds(x, y)
            && !self.blocked_by_building(x, y)
            && self.tiles[tile_index(x, y)].unit.is_none()
    }

    /// Whether a building blocks `(x, y)`.
    pub(crate) fn blocked_by_building(&self, x: i32, y: i32) -> bool {
        in_bounds(x, y) && self.tiles[tile_index(x, y)].building.is_some()
    }

    /// Whether a unit already reserved `(x, y)` for a step this tick.
    ///
    /// Slot reassignment consults this so it never hands a unit a tile another
    /// unit has already committed to entering.
    pub(crate) fn is_reserved(&self, x: i32, y: i32) -> bool {
        in_bounds(x, y) && self.reserved.contains(tile_index(x, y))
    }

    /// Reserves `index` for a unit moving this tick.
    ///
    /// Returns `false` when it was already reserved.
    pub(crate) fn reserve(&mut self, index: usize) -> bool {
        self.reserved.insert(index)
    }

    /// Atomically checks that `index` is free and reserves it.
    ///
    /// This is the movement decision primitive: two units can never decide to
    /// enter the same tile in one tick.
    pub(crate) fn try_claim(&mut self, index: usize) -> bool {
        let tile = self.tiles[index];
        if tile.unit.is_some() || tile.building.is_some() {
            return false;
        }
        self.reserve(index)
    }

    /// Nearest tile a unit may stand on, searched from `origin` outward.
    ///
    /// Deterministic ring order: radius `0, 1, 2, ...`; within a ring
    /// `dy = -r..=r` then `dx = -r..=r`, keeping only the ring's border. Ties
    /// therefore resolve row-major, exactly like the old production search and
    /// the initial-spawn probe. Returns `None` only when the whole map is
    /// occupied.
    pub(crate) fn free_tile_near(&self, origin: Position) -> Option<Position> {
        // Clamp the search origin into the map: an out-of-bounds origin (a
        // corrupt value) must still find the nearest map tile, and the radius
        // bound below is only complete when the origin is inside.
        let origin = Position::new(origin.x.clamp(0, MAP_W - 1), origin.y.clamp(0, MAP_H - 1));
        for radius in 0..=MAP_W.max(MAP_H) {
            for dy in -radius..=radius {
                for dx in -radius..=radius {
                    if dx.abs().max(dy.abs()) != radius {
                        continue;
                    }
                    let x = origin.x + dx;
                    let y = origin.y + dy;
                    if self.is_free_for_unit(x, y) {
                        return Some(Position::new(x, y));
                    }
                }
            }
        }
        None
    }

    /// Address of the tile buffer (used by tests to prove allocation reuse).
    #[cfg(test)]
    pub(crate) fn tiles_address(&self) -> usize {
        self.tiles.as_ptr() as usize
    }

    /// `(unit, building)` recorded on `(x, y)`, or `(None, None)` out of
    /// bounds. Test-only: lets a test compare the incrementally maintained
    /// grid against a fresh [`Placement::rebuild`] without rebuilding first.
    #[cfg(test)]
    pub(crate) fn tile_occupants(&self, x: i32, y: i32) -> (Option<Entity>, Option<Entity>) {
        if !in_bounds(x, y) {
            return (None, None);
        }
        let tile = self.tiles[tile_index(x, y)];
        (tile.unit, tile.building)
    }
}

#[cfg(test)]
mod tests;
