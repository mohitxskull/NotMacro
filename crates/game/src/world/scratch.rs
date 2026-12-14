//! Persistent per-`Game` scratch state for the simulation hot paths.
//!
//! Every buffer here is owned by [`Game`](super::Game) and reused every tick:
//! systems `clear`/`fill` them instead of allocating fresh `Vec`s, maps or sets.
//! In steady state a tick performs no heap allocation in these paths.
//!
//! Nothing in this module is part of the deterministic game state: the buffers
//! are pure scratch, are never hashed by [`Game::checksum`](super::Game::checksum)
//! and are always a pure function of the ECS. Most are rebuilt from scratch
//! whenever they are read; the fog refcounts are maintained incrementally
//! between ticks, with [`Game::rebuild_fog`](super::Game::rebuild_fog) as the
//! full-recompute fallback.

use std::collections::{BTreeMap, BTreeSet};

use notmacro_engine::ecs::EntityHandle as Entity;
use notmacro_engine::ecs::{Health, Position, Velocity};

use super::buildings::Building;
use super::map::{MAP_H, MAP_W};
use super::{AttackCooldown, Order, Projectile, StableId, Team, UnitKind};

/// Side length in tiles of one spatial broadphase cell.
pub(crate) const SPATIAL_CELL: i32 = 16;
/// Number of spatial cells along the x axis.
pub(crate) const GRID_W: i32 = MAP_W / SPATIAL_CELL;
/// Number of spatial cells along the y axis.
pub(crate) const GRID_H: i32 = MAP_H / SPATIAL_CELL;
/// Total number of spatial cells (256 for the 256x256 map).
pub(crate) const GRID_CELLS: usize = (GRID_W * GRID_H) as usize;

/// One entry in the dense spatial broadphase grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SpatialEntry {
    pub entity: Entity,
    pub stable: StableId,
    pub pos: Position,
    pub team: Team,
}

/// Row captured from the ECS before a movement pass.
pub(crate) type MoveSnapshot = (Entity, StableId, Position, Order, UnitKind);
/// A pending movement change, applied after every unit has been decided.
pub(crate) type MoveDecision = (Entity, Position, Position, Option<Order>);
/// Row captured from the ECS before a combat pass.
pub(crate) type UnitSnapshot = (
    Entity,
    StableId,
    Position,
    Team,
    UnitKind,
    Health,
    Order,
    AttackCooldown,
);
/// A shot decided this tick, spawned after the snapshot is done.
pub(crate) type Shot = (Position, StableId, Team, UnitKind);
/// Row captured from the ECS before a projectile pass.
pub(crate) type ProjectileRow = (Entity, Position, Velocity, Projectile);
/// A projectile impact to resolve after the pass.
pub(crate) type ProjectileImpact = (Entity, i32, Position);
/// A projectile state change to write back after the pass.
pub(crate) type ProjectileUpdate = (Entity, Position, Velocity, Projectile);

/// Reusable simulation buffers.
///
/// Grouped by system. See the field docs for what each buffer is for.
pub(crate) struct Scratch {
    // --- Spatial broadphase (combat target/projectile lookups) -------------
    /// Dense uniform grid: one bucket per [`SPATIAL_CELL`] x [`SPATIAL_CELL`]
    /// tile cell, indexed row-major. Buckets keep their capacity across ticks.
    pub spatial: Vec<Vec<SpatialEntry>>,
    /// Flat list of units+buildings, sorted by entity id, used to refill
    /// `spatial` deterministically.
    pub spatial_entries: Vec<SpatialEntry>,
    /// 3x3 neighbourhood of the last query, in fixed cell order.
    pub nearby: Vec<SpatialEntry>,

    // --- Movement ----------------------------------------------------------
    /// Per-tile occupant (`None` when free) for O(1) collision checks.
    pub occupancy: Vec<Option<Entity>>,
    /// Unit positions by stable id, for attack-target chasing.
    pub unit_positions: BTreeMap<StableId, Position>,
    /// Tiles claimed by units already moved this tick.
    pub reserved: BTreeSet<(i32, i32)>,
    /// Snapshot of movement-relevant unit state.
    pub move_snapshot: Vec<MoveSnapshot>,
    /// Movement decisions gathered before they are applied.
    pub move_decisions: Vec<MoveDecision>,
    /// Distinct flow-field destinations needed this tick.
    pub flow_targets: Vec<(i32, i32)>,
    /// Generic `(stable id, entity, position)` scratch for occupancy rebuilds.
    pub entity_positions: Vec<(StableId, Entity, Position)>,

    // --- Combat ------------------------------------------------------------
    /// Snapshot of combat-relevant unit state.
    pub unit_snapshot: Vec<UnitSnapshot>,
    /// Positions of every attackable entity (units and buildings), by stable id.
    pub positions: BTreeMap<StableId, Position>,
    /// Building positions gathered before merging into `positions`.
    pub building_positions: Vec<(StableId, Position)>,
    /// New orders decided this tick.
    pub new_orders: Vec<(Entity, Order)>,
    /// Cooldown writes decided this tick.
    pub cooldowns: Vec<(Entity, u32)>,
    /// Shots decided this tick.
    pub shots: Vec<Shot>,
    /// Snapshot of live projectiles.
    pub projectiles: Vec<ProjectileRow>,
    /// Impacts resolved after the projectile pass.
    pub impacts: Vec<ProjectileImpact>,
    /// Expired projectile entities.
    pub expired: Vec<Entity>,
    /// Projectile updates written back after the pass.
    pub updates: Vec<ProjectileUpdate>,

    // --- Fog of war --------------------------------------------------------
    /// Player-team vision sources: the last stamped position per unit.
    ///
    /// Diffing this map against the ECS is what makes fog incremental: only
    /// units that moved, spawned or despawned since the previous tick pay for a
    /// vision-disc update.
    pub fog_eyes: BTreeMap<Entity, Position>,
    /// Sorted `(entity, position)` list of the current player eyes.
    pub fog_current: Vec<(Entity, Position)>,
    /// Eyes that disappeared or moved since the previous tick.
    pub fog_stale: Vec<(Entity, Position)>,
    /// Per-tile number of eyes whose vision disc covers the tile.
    ///
    /// `visible[i]` is exactly `fog_counts[i] > 0`, so overlapping discs and
    /// one of several overlapping eyes leaving are handled exactly.
    pub fog_counts: Vec<u32>,
    /// Sorted, deduped tiles of one building footprint set: every tile that
    /// blocks sight because a building stands on it.
    pub fog_buildings: Vec<(i32, i32)>,
    /// The building occluders the current fog state was computed with.
    ///
    /// When this differs from `fog_buildings` the whole fog grid is rebuilt,
    /// because every eye's line of sight may have changed.
    pub fog_buildings_prev: Vec<(i32, i32)>,
    /// Reused output buffer for one eye's line-of-sight pass.
    pub fog_visible_tiles: Vec<usize>,
    /// Second visibility buffer used by the full [`Game::rebuild_fog`] fallback
    /// (filled, stamped, then swapped into `visible`).
    pub fog_visible_next: Vec<bool>,

    // --- Production spawn placement ---------------------------------------
    /// Dense occupied-tile flags for `free_spawn_near`.
    pub spawn_occupied: Vec<bool>,
    /// Indices set in `spawn_occupied`, cleared on the next spawn query.
    pub spawn_touched: Vec<usize>,

    // --- Cleanup -----------------------------------------------------------
    /// Dead units `(entity, position, team, kind)`.
    pub dead_units: Vec<(Entity, Position, Team, UnitKind)>,
    /// Projectiles that expired this tick.
    pub dead_projectiles: Vec<Entity>,
    /// Dead buildings `(entity, position, building)`.
    pub dead_buildings: Vec<(Entity, Position, Building)>,
    /// Combined despawn list (sorted and deduped before removal).
    pub despawn: Vec<Entity>,
}

impl Scratch {
    pub(crate) fn new() -> Self {
        let tiles = (MAP_W * MAP_H) as usize;
        Self {
            spatial: (0..GRID_CELLS).map(|_| Vec::new()).collect(),
            spatial_entries: Vec::new(),
            nearby: Vec::new(),

            occupancy: vec![None; tiles],
            unit_positions: BTreeMap::new(),
            reserved: BTreeSet::new(),
            move_snapshot: Vec::new(),
            move_decisions: Vec::new(),
            flow_targets: Vec::new(),
            entity_positions: Vec::new(),

            unit_snapshot: Vec::new(),
            positions: BTreeMap::new(),
            building_positions: Vec::new(),
            new_orders: Vec::new(),
            cooldowns: Vec::new(),
            shots: Vec::new(),
            projectiles: Vec::new(),
            impacts: Vec::new(),
            expired: Vec::new(),
            updates: Vec::new(),

            fog_eyes: BTreeMap::new(),
            fog_current: Vec::new(),
            fog_stale: Vec::new(),
            fog_counts: vec![0; tiles],
            fog_buildings: Vec::new(),
            fog_buildings_prev: Vec::new(),
            fog_visible_tiles: Vec::new(),
            fog_visible_next: vec![false; tiles],

            spawn_occupied: vec![false; tiles],
            spawn_touched: Vec::new(),

            dead_units: Vec::new(),
            dead_projectiles: Vec::new(),
            dead_buildings: Vec::new(),
            despawn: Vec::new(),
        }
    }

    /// Row-major cell index for a tile coordinate, clamped to the grid.
    pub(crate) fn cell_index(x: i32, y: i32) -> usize {
        let cx = x.div_euclid(SPATIAL_CELL).clamp(0, GRID_W - 1);
        let cy = y.div_euclid(SPATIAL_CELL).clamp(0, GRID_H - 1);
        (cy * GRID_W + cx) as usize
    }

    /// Cell coordinates for a tile coordinate, clamped to the grid.
    pub(crate) fn cell_coords(x: i32, y: i32) -> (i32, i32) {
        (
            x.div_euclid(SPATIAL_CELL).clamp(0, GRID_W - 1),
            y.div_euclid(SPATIAL_CELL).clamp(0, GRID_H - 1),
        )
    }
}

/// Collects the 3x3 neighbourhood of `pos` into `out` without sorting.
///
/// Cells are visited in a fixed `dy`/`dx` order. Callers that only need a
/// minimum/maximum candidate track it inline with a total-order tie-break, so
/// the sort is pure overhead for them. `out` keeps its capacity, so repeated
/// calls do not allocate.
pub(crate) fn collect_nearby_unsorted(
    pos: Position,
    grid: &[Vec<SpatialEntry>],
    out: &mut Vec<SpatialEntry>,
) {
    out.clear();
    let (cx, cy) = Scratch::cell_coords(pos.x, pos.y);
    for dy in -1..=1 {
        for dx in -1..=1 {
            let nx = cx + dx;
            let ny = cy + dy;
            if nx < 0 || ny < 0 || nx >= GRID_W || ny >= GRID_H {
                continue;
            }
            out.extend_from_slice(&grid[(ny * GRID_W + nx) as usize]);
        }
    }
}

/// Collects the 3x3 neighbourhood of `pos` into `out`, sorted by stable id.
///
/// Use this when iteration order is load-bearing; otherwise prefer
/// [`collect_nearby_unsorted`]. `out` keeps its capacity.
///
/// No current hot path needs the order (both other combat callers only pick a
/// minimum with a total-order tie-break), so this stays available for
/// order-sensitive queries and tests.
#[allow(dead_code)]
pub(crate) fn collect_nearby(
    pos: Position,
    grid: &[Vec<SpatialEntry>],
    out: &mut Vec<SpatialEntry>,
) {
    collect_nearby_unsorted(pos, grid, out);
    out.sort_by_key(|entry| entry.stable);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::Game;

    #[test]
    fn unsorted_nearby_is_the_sorted_set_as_a_multiset() {
        let mut game = Game::new(7);
        game.tick();
        let pos = game
            .ecs
            .query::<(Entity, &Position)>()
            .iter()
            .next()
            .map(|(_, position)| *position)
            .expect("a starting unit");

        let mut sorted = Vec::new();
        let mut unsorted = Vec::new();
        collect_nearby(pos, &game.scratch.spatial, &mut sorted);
        collect_nearby_unsorted(pos, &game.scratch.spatial, &mut unsorted);

        assert_eq!(sorted.len(), unsorted.len());
        unsorted.sort_by_key(|entry| entry.stable);
        assert_eq!(sorted, unsorted);
    }

    #[test]
    fn grid_covers_the_map_without_gaps() {
        assert_eq!(GRID_W * SPATIAL_CELL, MAP_W);
        assert_eq!(GRID_H * SPATIAL_CELL, MAP_H);
        assert_eq!(GRID_CELLS, 256);
        // Corners map to the first and last bucket.
        assert_eq!(Scratch::cell_index(0, 0), 0);
        assert_eq!(Scratch::cell_index(MAP_W - 1, MAP_H - 1), GRID_CELLS - 1);
        // A coordinate inside a cell maps to the same bucket as its origin.
        assert_eq!(
            Scratch::cell_index(17, 3),
            Scratch::cell_index(SPATIAL_CELL, 0)
        );
        // Out-of-range coordinates clamp instead of panicking.
        assert_eq!(Scratch::cell_index(-5, -5), 0);
        assert_eq!(Scratch::cell_index(MAP_W + 5, MAP_H + 5), GRID_CELLS - 1);
    }
}
