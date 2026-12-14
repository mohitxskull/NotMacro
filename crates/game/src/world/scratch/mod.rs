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
//!
//! Layout:
//! - `spatial`: the broadphase grid, ring search and query footprint.
//! - `table`: generation-stamped dense replacements for per-tick maps/sets.

mod spatial;
mod table;

use notmacro_engine::prelude::{EntityHandle as Entity, Position};

use super::buildings::Building;
use super::map::{MAP_H, MAP_W};
use super::{Order, StableId, Team, UnitKind};

pub(crate) use spatial::{
    cell_distance_fx_sq, cell_distance_sq, for_each_cell_in_ring, QueryRect, SpatialEntry,
    SpatialGrid, GRID_CELLS, GRID_W, SPATIAL_CELL,
};
pub(crate) use table::{StampedTable, TileStamps};

/// Row captured from the ECS before a movement pass.
pub(crate) type MoveSnapshot = (Entity, StableId, Position, Order, UnitKind);
/// A pending movement change, applied after every unit has been decided.
pub(crate) type MoveDecision = (Entity, Position, Position, Option<Order>);
/// A shot decided this tick: `(shooter, origin, target, team, kind)`.
///
/// Sorted by shooter before spawning, so projectile ids do not depend on ECS
/// iteration order.
pub(crate) type Shot = (StableId, Position, StableId, Team, UnitKind);
/// A projectile that expired this tick, with its stable id.
pub(crate) type ExpiredProjectile = (Entity, StableId);
/// A projectile impact to resolve after the pass.
pub(crate) type ProjectileImpact = (Entity, i32, Position);

/// Reusable simulation buffers.
///
/// Grouped by system. See the field docs for what each buffer is for.
pub(crate) struct Scratch {
    // --- Spatial broadphase (combat target/projectile lookups) -------------
    /// Dense uniform grid: one bucket per [`SPATIAL_CELL`] x [`SPATIAL_CELL`]
    /// tile cell, indexed row-major.
    pub spatial: SpatialGrid,

    // --- Movement ----------------------------------------------------------
    /// Per-tile occupant (`None` when free) for O(1) collision checks.
    pub occupancy: Vec<Option<Entity>>,
    /// Unit positions by stable id, for attack-target chasing.
    pub unit_positions: StampedTable<Position>,
    /// Tiles claimed by units already moved this tick.
    pub reserved: TileStamps,
    /// Snapshot of movement-relevant unit state.
    pub move_snapshot: Vec<MoveSnapshot>,
    /// Movement decisions gathered before they are applied.
    pub move_decisions: Vec<MoveDecision>,
    /// Distinct flow-field destinations needed this tick.
    pub flow_targets: Vec<(i32, i32)>,
    /// Generic `(stable id, entity, position)` scratch for occupancy rebuilds.
    pub entity_positions: Vec<(StableId, Entity, Position)>,

    // --- Combat ------------------------------------------------------------
    /// Positions of every attackable entity (units and buildings), by stable id.
    pub positions: StampedTable<Position>,
    /// New orders decided this tick.
    pub new_orders: Vec<(Entity, Order)>,
    /// Cooldown writes decided this tick.
    pub cooldowns: Vec<(Entity, u32)>,
    /// Shots decided this tick.
    pub shots: Vec<Shot>,
    /// Impacts resolved after the projectile pass.
    pub impacts: Vec<ProjectileImpact>,
    /// Expired projectile entities, with their stable ids.
    pub expired: Vec<ExpiredProjectile>,

    // --- Fog of war --------------------------------------------------------
    /// Player-team vision sources: the last stamped position per unit.
    ///
    /// Sorted by entity bits and diffed against the ECS: only units that
    /// moved, spawned or despawned since the previous tick pay for a vision-disc
    /// update. A sorted `Vec` (not a map) is used because it is rebuilt from
    /// scratch every tick and never allocates once warm.
    pub fog_eyes: Vec<(Entity, Position)>,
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

    // --- AI ----------------------------------------------------------------
    /// Reused entity list for AI mass-order passes (never allocated per cycle).
    pub ai_units: Vec<Entity>,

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
            spatial: SpatialGrid::new(GRID_CELLS),

            occupancy: vec![None; tiles],
            unit_positions: StampedTable::new(),
            reserved: TileStamps::new(tiles),
            move_snapshot: Vec::new(),
            move_decisions: Vec::new(),
            flow_targets: Vec::new(),
            entity_positions: Vec::new(),

            positions: StampedTable::new(),
            new_orders: Vec::new(),
            cooldowns: Vec::new(),
            shots: Vec::new(),
            impacts: Vec::new(),
            expired: Vec::new(),

            fog_eyes: Vec::new(),
            fog_current: Vec::new(),
            fog_stale: Vec::new(),
            fog_counts: vec![0; tiles],
            fog_buildings: Vec::new(),
            fog_buildings_prev: Vec::new(),
            fog_visible_tiles: Vec::new(),
            fog_visible_next: vec![false; tiles],

            spawn_occupied: vec![false; tiles],
            spawn_touched: Vec::new(),

            ai_units: Vec::new(),

            dead_units: Vec::new(),
            dead_projectiles: Vec::new(),
            dead_buildings: Vec::new(),
            despawn: Vec::new(),
        }
    }

    /// Row-major cell index for a tile coordinate, clamped to the grid.
    pub(crate) fn cell_index(x: i32, y: i32) -> usize {
        spatial::cell_index(x, y)
    }

    /// Cell coordinates for a tile coordinate, clamped to the grid.
    pub(crate) fn cell_coords(x: i32, y: i32) -> (i32, i32) {
        spatial::cell_coords(x, y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_covers_the_map_without_gaps() {
        assert_eq!(GRID_W * SPATIAL_CELL, MAP_W);
        assert_eq!(spatial::GRID_H * SPATIAL_CELL, MAP_H);
        assert_eq!(GRID_CELLS, 65536);
        // Corners map to the first and last bucket.
        assert_eq!(Scratch::cell_index(0, 0), 0);
        assert_eq!(Scratch::cell_index(MAP_W - 1, MAP_H - 1), GRID_CELLS - 1);
        // A coordinate maps to its row-major cell.
        assert_eq!(Scratch::cell_index(17, 3), (3 * GRID_W + 17) as usize);
        // Out-of-range coordinates clamp instead of panicking.
        assert_eq!(Scratch::cell_index(-5, -5), 0);
        assert_eq!(Scratch::cell_index(MAP_W + 5, MAP_H + 5), GRID_CELLS - 1);
    }

    #[test]
    fn stamped_table_respects_generations() {
        let mut table: StampedTable<i32> = StampedTable::new();
        table.begin();
        table.insert(3, 30);
        assert_eq!(table.get(3), Some(30));
        assert_eq!(table.get(2), None);

        table.begin();
        assert_eq!(table.get(3), None, "old generation is invalid");
        table.insert(2, 20);
        assert_eq!(table.get(2), Some(20));
        assert_eq!(table.get(3), None);
    }

    #[test]
    fn tile_stamps_reserve_once_per_generation() {
        let mut stamps = TileStamps::new(4);
        stamps.begin();
        assert!(stamps.insert(2));
        assert!(!stamps.insert(2), "already reserved this generation");
        stamps.begin();
        assert!(stamps.insert(2), "a new generation starts unreserved");
    }

    #[test]
    fn ring_cells_are_the_chebyshev_square() {
        let mut cells = Vec::new();
        for ring in 0..=1 {
            cells.clear();
            for_each_cell_in_ring(10, 10, ring, |cell| cells.push(cell));
            if ring == 0 {
                assert_eq!(cells, [10 * GRID_W as usize + 10]);
            } else {
                assert_eq!(cells.len(), 8);
                // Every ring cell is exactly one cell away on one axis.
                for &cell in &cells {
                    let x = (cell % GRID_W as usize) as i32;
                    let y = (cell / GRID_W as usize) as i32;
                    assert_eq!((x - 10).abs().max((y - 10).abs()), 1);
                }
            }
        }
    }

    #[test]
    fn cell_distance_is_zero_inside_and_exact_outside() {
        let inside = Position::new(SPATIAL_CELL, SPATIAL_CELL);
        assert_eq!(cell_distance_sq(inside, 1, 1), 0);
        // The first tile of cell 1 is one tile right of cell 0's last tile.
        assert_eq!(cell_distance_sq(inside, 0, 1), 1);
        let far = Position::new(3 * SPATIAL_CELL, SPATIAL_CELL);
        assert_eq!(
            cell_distance_sq(far, 0, 1),
            ((2 * SPATIAL_CELL + 1) as i64).pow(2)
        );
    }

    #[test]
    fn block_index_covers_every_occupied_cell_once() {
        let mut ecs = notmacro_engine::prelude::Ecs::new();
        let entity = ecs.spawn(());
        let mut grid = SpatialGrid::new(GRID_CELLS);
        let positions = [
            (0, 0),
            (15, 15),
            (16, 0),
            (0, 16),
            (31, 17),
            (255, 255),
            (40, 40),
        ];
        grid.clear();
        for (id, (x, y)) in positions.iter().enumerate() {
            grid.push(
                Scratch::cell_index(*x, *y),
                SpatialEntry {
                    entity,
                    stable: StableId::new(id as u64),
                    pos: Position::new(*x, *y),
                    team: Team(0),
                },
            );
        }
        grid.finish();

        let mut seen = Vec::new();
        for by in 0..MAP_H / 16 {
            for bx in 0..MAP_W / 16 {
                seen.extend(grid.block(bx, by).iter().map(|entry| entry.stable.get()));
            }
        }
        seen.sort_unstable();
        let mut expected: Vec<u64> = (0..positions.len() as u64).collect();
        expected.sort_unstable();
        assert_eq!(seen, expected, "every entry appears in exactly one block");
    }

    #[test]
    fn query_rect_is_the_legacy_3x3_block() {
        let rect = QueryRect::around(Position::new(40, 40));
        // 40 is in 16-tile cell 2, so the block spans tiles 16..=63.
        assert!(rect.contains(16, 16));
        assert!(rect.contains(63, 63));
        assert!(!rect.contains(15, 40));
        assert!(!rect.contains(64, 40));
    }
}
