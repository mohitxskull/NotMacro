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
//! - `table`: generation-stamped open-addressing replacements for per-tick
//!   maps/sets, sized by the live entries rather than the id range.
//!
//! The broadphase itself now lives in `notmacro_engine::spatial`; this module
//! only defines the game's entry payload and keeps the index in [`Scratch`].

mod table;

use notmacro_engine::prelude::{EntityHandle as Entity, Grid, Position, SpatialIndex};

use super::buildings::Building;
use super::map::{MAP_H, MAP_W};
use super::{CombatTarget, Order, StableId, Team, UnitKind, TEAM_COUNT};

pub(crate) use table::{slot_index, StampedTable, TileStamps};

/// Side of the legacy broadphase block, in tiles.
pub(crate) const QUERY_CELL: i32 = 16;
// Rounded up so a map whose size is not a multiple of `QUERY_CELL` still has a
// block covering its last tiles (the bounds are clamped below).
/// Legacy blocks along the X axis.
pub(crate) const SPATIAL_BLOCKS_W: i32 = MAP_W.saturating_add(QUERY_CELL - 1) / QUERY_CELL;
/// Legacy blocks along the Y axis.
pub(crate) const SPATIAL_BLOCKS_H: i32 = MAP_H.saturating_add(QUERY_CELL - 1) / QUERY_CELL;
/// Total legacy blocks.
pub(crate) const SPATIAL_BLOCKS: usize = SPATIAL_BLOCKS_W as usize * SPATIAL_BLOCKS_H as usize;

/// Legacy block containing tile `(x, y)`, clamped to the map.
pub(crate) fn block_index(x: i32, y: i32) -> usize {
    let bx = x.div_euclid(QUERY_CELL).clamp(0, SPATIAL_BLOCKS_W - 1);
    let by = y.div_euclid(QUERY_CELL).clamp(0, SPATIAL_BLOCKS_H - 1);
    (by * SPATIAL_BLOCKS_W + bx) as usize
}

/// One broadphase entry: an attackable entity and the state targeting needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SpatialEntry {
    /// Runtime handle of the entity.
    pub entity: Entity,
    /// Persistent identity used for deterministic tie-breaks.
    pub stable: StableId,
    /// Tile position at rebuild time.
    pub pos: Position,
    /// Owner team.
    pub team: Team,
}

/// One cached fog visible-tile list, keyed by eye position.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FogCacheEntry {
    /// Cache generation the entry belongs to; `0` means never written.
    pub stamp: u32,
    /// Start of the list in [`Scratch::fog_cache_tiles`].
    pub start: u32,
    /// Number of tiles in the list.
    pub len: u32,
}

/// One eye's staged visible-tile list for the batched fog pass.
///
/// Tile indices as `u16` (the map fits comfortably); the backing `Vec` is
/// retained and reused across eyes and ticks.
#[derive(Default)]
pub(crate) struct FogDisc {
    pub tiles: Vec<u16>,
}

/// Row captured from the ECS before a movement pass.
pub(crate) type MoveSnapshot = (Entity, StableId, Position, Order, UnitKind, CombatTarget);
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
    /// Dense uniform grid over the tile map, rebuilt from the ECS each tick.
    pub spatial: SpatialIndex<SpatialEntry>,
    /// Per-(legacy block, team) entry counts, indexed
    /// `block * TEAM_COUNT + team`.
    ///
    /// Rebuilt with the spatial grid. Target acquisition uses it to skip its
    /// whole search when the query rectangle holds no enemy.
    pub spatial_team_blocks: Vec<u32>,

    // --- Movement ----------------------------------------------------------
    /// Per-tile occupant (`None` when free) for O(1) collision checks.
    pub occupancy: Vec<Option<Entity>>,
    /// Positions of every attackable entity (units and buildings) by stable
    /// id, for attack-target chasing.
    pub attack_targets: StampedTable<Position>,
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
    /// Combat-target writes decided this tick.
    pub new_targets: Vec<(Entity, CombatTarget)>,
    /// Cooldown writes decided this tick.
    pub cooldowns: Vec<(Entity, u32)>,
    /// Shots decided this tick.
    pub shots: Vec<Shot>,
    /// Per-tile sight blockers for the combat pass: opaque terrain (forest)
    /// plus building tiles, rebuilt at the start of the pass.
    ///
    /// The fog pass keeps the same information, but it runs after combat, so
    /// its state is a tick stale here. A flat table makes each step of a
    /// line-of-sight check one indexed read instead of a terrain decode plus a
    /// binary search over buildings.
    pub combat_opaque: Vec<bool>,
    /// Impacts resolved after the projectile pass.
    pub impacts: Vec<ProjectileImpact>,
    /// Expired projectile entities, with their stable ids.
    pub expired: Vec<ExpiredProjectile>,

    // --- Fog of war --------------------------------------------------------
    /// Player-team vision sources at the end of the previous tick, keyed by
    /// stable id. Generation-stamped, so the per-tick diff is O(1) per id.
    pub fog_eyes_prev: StampedTable<Position>,
    /// Player-team vision sources for the current tick (same keying).
    pub fog_eyes_next: StampedTable<Position>,
    /// Stable ids present in `fog_eyes_prev`, used to enumerate removals.
    pub fog_eye_ids_prev: Vec<u64>,
    /// Stable ids present in `fog_eyes_next`.
    pub fog_eye_ids_next: Vec<u64>,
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
    /// Cached visible-tile list per eye position, indexed by tile.
    ///
    /// Lets a moved eye's old disc be removed without shadowcasting it again;
    /// invalidated as a whole when occluders change.
    pub fog_cache: Vec<FogCacheEntry>,
    /// Flat arena backing `fog_cache` (tile indices).
    pub fog_cache_tiles: Vec<u16>,
    /// Generation of the cache; bumped whenever occluders are rebuilt.
    pub fog_cache_epoch: u32,
    /// Reusable per-eye visible lists staged for the batched fog pass.
    pub fog_discs: Vec<FogDisc>,
    /// Eyes queued for the batched fog pass: `(position, add)`.
    pub fog_pending: Vec<(Position, bool)>,
    /// Eyes of one batch chunk that missed the position cache.
    pub fog_misses: Vec<(Position, bool)>,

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
            spatial: SpatialIndex::new(
                Grid::new(MAP_W, MAP_H, 1).expect("map fits a spatial grid"),
            ),
            spatial_team_blocks: vec![0; SPATIAL_BLOCKS * TEAM_COUNT],

            occupancy: vec![None; tiles],
            attack_targets: StampedTable::new(),
            reserved: TileStamps::new(tiles),
            move_snapshot: Vec::new(),
            move_decisions: Vec::new(),
            flow_targets: Vec::new(),
            entity_positions: Vec::new(),

            positions: StampedTable::new(),
            new_targets: Vec::new(),
            cooldowns: Vec::new(),
            shots: Vec::new(),
            combat_opaque: vec![false; tiles],
            impacts: Vec::new(),
            expired: Vec::new(),

            fog_eyes_prev: StampedTable::new(),
            fog_eyes_next: StampedTable::new(),
            fog_eye_ids_prev: Vec::new(),
            fog_eye_ids_next: Vec::new(),
            fog_counts: vec![0; tiles],
            fog_buildings: Vec::new(),
            fog_buildings_prev: Vec::new(),
            fog_visible_tiles: Vec::new(),
            fog_visible_next: vec![false; tiles],
            fog_cache: vec![FogCacheEntry::default(); tiles],
            fog_cache_tiles: Vec::new(),
            fog_cache_epoch: 1,
            fog_discs: Vec::new(),
            fog_pending: Vec::new(),
            fog_misses: Vec::new(),

            spawn_occupied: vec![false; tiles],
            spawn_touched: Vec::new(),

            ai_units: Vec::new(),

            dead_units: Vec::new(),
            dead_projectiles: Vec::new(),
            dead_buildings: Vec::new(),
            despawn: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broadphase_grid_covers_the_map_without_gaps() {
        let grid = Grid::new(MAP_W, MAP_H, 1).expect("map fits a spatial grid");
        assert_eq!(grid.cells_w(), MAP_W);
        assert_eq!(grid.cells_h(), MAP_H);
        assert_eq!(grid.cell_count(), (MAP_W * MAP_H) as usize);
        // Corners map to the first and last bucket.
        assert_eq!(grid.cell_index(0, 0), 0);
        assert_eq!(grid.cell_index(MAP_W - 1, MAP_H - 1), grid.cell_count() - 1);
        // A coordinate maps to its row-major cell.
        assert_eq!(grid.cell_index(17, 3), (3 * MAP_W + 17) as usize);
        // Out-of-range coordinates clamp instead of panicking.
        assert_eq!(grid.cell_index(-5, -5), 0);
        assert_eq!(grid.cell_index(MAP_W + 5, MAP_H + 5), grid.cell_count() - 1);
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
}
