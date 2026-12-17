//! One-time repair of legacy saves on restore.
//!
//! Versions 3 and 4 predate the shared placement grid: the initial spawn
//! sampled tiles with replacement, so a unit could share a tile with another
//! unit or stand on a building. Those saves are still accepted, but the world
//! must be valid to be saved again, so the overlap is repaired deterministically
//! here instead of being carried forward.

use notmacro_engine::prelude::EntityHandle as Entity;
use notmacro_engine::prelude::Position;

use super::super::placement::Placement;
use super::super::{Building, Game, StableId, UnitKind};

impl Game {
    /// Repairs the overlapping spawn of a pre-placement save once, on restore.
    ///
    /// Buildings are recorded first, then units in ascending stable-id order:
    /// the lowest id on a tile keeps it and the others move to the nearest free
    /// tile (deterministic ring order, see [`Placement::free_tile_near`]). The
    /// resulting world has no unit/unit or unit/building overlap.
    ///
    /// If the map is completely full the overlap is left in place: the next
    /// save then fails validation rather than silently losing a unit.
    pub(super) fn migrate_legacy_placement(&mut self) {
        let mut placement = Placement::new();

        let mut buildings: Vec<(StableId, Entity, Position, Building)> = self
            .ecs
            .query::<(Entity, &StableId, &Position, &Building)>()
            .iter()
            .map(|(entity, stable, pos, building)| (*stable, entity, *pos, *building))
            .collect();
        buildings.sort_unstable_by_key(|(stable, ..)| *stable);
        for (_, entity, pos, building) in buildings {
            // Two buildings on one tile cannot be repaired (a building cannot
            // be relocated), so keep the first and let the next save report it.
            if !placement.blocked_by_building(pos.x, pos.y) {
                placement.place_building(entity, building.kind(), pos.x, pos.y);
            }
        }

        let mut units: Vec<(StableId, Entity, Position)> = self
            .ecs
            .query::<(Entity, &StableId, &Position, &UnitKind)>()
            .iter()
            .map(|(entity, stable, pos, _)| (*stable, entity, *pos))
            .collect();
        units.sort_unstable_by_key(|(stable, ..)| *stable);
        for (_, entity, pos) in units {
            if placement.place_unit(entity, pos) {
                continue;
            }
            let Some(free) = placement.free_tile_near(pos) else {
                continue;
            };
            placement.place_unit(entity, free);
            if let Ok(mut position) = self.ecs.get_mut::<Position>(entity) {
                *position = free;
            }
        }
    }
}
