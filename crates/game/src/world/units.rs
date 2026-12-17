//! Unit spawning and roster helpers.
//!
//! The starting armies are a deterministic function of the seed. Their layout
//! changed once, from sampling tiles with replacement to injective placement
//! (one unit per tile), which changes every checksum and therefore invalidates
//! replays recorded with the old generator. The save payload version was
//! bumped alongside the matching restore rules. `spawn_team_units` documents
//! the exact draw order.

use notmacro_engine::prelude::{
    Ecs, EntityHandle as Entity, Health, Position, Simulation, Velocity,
};

use super::identity::{take_stable_id, track_entity};
use super::map::{MAP_H, MAP_W};
use super::placement::Placement;
use super::{
    AttackCooldown, CombatTarget, Game, IdentityState, MoveGoal, Order, Selected, StableId, Team,
    UnitKind,
};

/// Player (human) team id.
pub const PLAYER_TEAM: u8 = 0;

/// Hit points of a fresh infantry unit.
const INFANTRY_HEALTH: i32 = 60;
/// Hit points of a fresh tank unit.
const TANK_HEALTH: i32 = 160;
/// Units of each kind per team: 1,500 per team puts the slice at 3,000 units,
/// the first rung of the scale ladder. The rally area is unchanged, so the
/// slice is also ten times denser than the 300-unit one.
const PER_TEAM_INFANTRY: i32 = 750;
const PER_TEAM_TANKS: i32 = 750;

/// Maximum spawn offset (in tiles) from a team's rally centre, on each axis.
const SPAWN_SPREAD: i32 = 28;
/// Rally centre x for the player army.
const PLAYER_SPAWN_X: i32 = 96;
/// Rally centre x for the AI army.
const AI_SPAWN_X: i32 = 160;
/// Both armies rally around the vertical middle of the map.
const SPAWN_Y: i32 = MAP_H / 2;
/// Clamp so a spawned unit is never on the map border.
const SPAWN_MARGIN: i32 = 1;

/// Maximum hit points for a freshly built unit.
pub(super) fn unit_health(kind: UnitKind) -> i32 {
    match kind {
        UnitKind::Infantry => INFANTRY_HEALTH,
        UnitKind::Tank => TANK_HEALTH,
    }
}

/// Spawns a fully equipped unit entity and returns its handle.
///
/// The component bundle is RTS-specific, so the helper lives in the game
/// rather than in the generic engine ECS.
pub(super) fn spawn_unit_entity(
    ecs: &mut Ecs,
    position: Position,
    velocity: Velocity,
    health: Health,
    team: Team,
    kind: UnitKind,
    stable: StableId,
) -> Entity {
    ecs.spawn((
        position,
        velocity,
        health,
        team,
        kind,
        Selected(false),
        Order::Idle,
        CombatTarget(None),
        AttackCooldown(0),
        MoveGoal::default(),
        stable,
    ))
}

impl Game {
    /// Number of living units.
    pub fn unit_count(&self) -> usize {
        self.ecs.query::<(&Position, &UnitKind)>().iter().count()
    }

    /// Spawns one fully equipped unit at `pos` (the production spawn path).
    ///
    /// Returns the new handle so a caller that owns placement state (such as
    /// production) can record it in the shared grid.
    pub(super) fn spawn_unit_at(&mut self, team: u8, kind: UnitKind, pos: Position) -> Entity {
        let stable = self.alloc_stable_id();
        let entity = spawn_unit_entity(
            &mut self.ecs,
            pos,
            Velocity::default(),
            Health::new(unit_health(kind)),
            Team(team),
            kind,
            stable,
        );
        self.register_stable(stable, entity);
        entity
    }

    /// Spawns `count` extra units in a deterministic map-wide grid.
    ///
    /// Measurement helper for scale stress, not gameplay. Teams alternate and
    /// the mix favours infantry but includes tanks, so the added load exercises
    /// movement, combat, projectiles, cleanup and fog together. Positions walk
    /// the interior of the map row-major and wrap, so counts below the tile
    /// count are spread evenly and larger counts stack on dense tiles.
    ///
    /// It consumes no simulation randomness, so the seeded RNG stream (and the
    /// checksum of the pre-existing world) is untouched, and it does not touch
    /// the economy or production queues.
    ///
    /// It bypasses the shared placement grid on purpose: larger counts stack
    /// units on dense tiles. Such worlds are for measurement only and are not
    /// restorable from a current-format save.
    pub fn stress_spawn(&mut self, count: usize) {
        let span = (MAP_W - 2) as usize;
        let rows = (MAP_H - 2) as usize;
        for index in 0..count {
            let x = 1 + (index % span) as i32;
            let y = 1 + ((index / span) % rows) as i32;
            let team = (index % 2) as u8;
            let kind = if index % 3 == 0 {
                UnitKind::Tank
            } else {
                UnitKind::Infantry
            };
            self.spawn_unit_at(team, kind, Position::new(x, y));
        }
    }

    pub(super) fn spawn_armies(&mut self) {
        // Disjoint-field borrows: counting RNG methods from `sim`, entities
        // from `ecs`, and the shared placement grid from `scratch`. Going
        // through the methods keeps the draw counter (and therefore the RNG
        // fingerprint) accurate.
        let Self {
            sim,
            ecs,
            identity,
            scratch,
            ..
        } = self;
        let mut spawn = SpawnContext {
            sim,
            ecs,
            identity,
            placement: &mut scratch.placement,
        };

        for team in [PLAYER_TEAM, 1u8] {
            let center_x = if team == PLAYER_TEAM {
                PLAYER_SPAWN_X
            } else {
                AI_SPAWN_X
            };
            spawn_team_units(
                &mut spawn,
                team,
                center_x,
                PER_TEAM_INFANTRY,
                UnitKind::Infantry,
                INFANTRY_HEALTH,
            );
            spawn_team_units(
                &mut spawn,
                team,
                center_x,
                PER_TEAM_TANKS,
                UnitKind::Tank,
                TANK_HEALTH,
            );
        }
    }
}

/// Mutable borrows shared by the army-spawning helpers.
struct SpawnContext<'a> {
    sim: &'a mut Simulation,
    ecs: &'a mut Ecs,
    identity: &'a mut IdentityState,
    placement: &'a mut Placement,
}

/// Spawns `count` units of one kind around `center_x`, tracking their ids.
///
/// Determinism: each unit draws `x` then `y` from the seeded RNG exactly like
/// the original generator (so the RNG stream is unchanged), and the drawn tile
/// is then resolved to the nearest free tile by
/// [`Placement::free_tile_near`]: Chebyshev rings outward, row-major within a
/// ring. This is a deterministic probe rather than rejection sampling, so the
/// draw sequence stays one `(x, y)` pair per unit no matter how crowded the
/// rally area is. Two teams whose rally areas overlap still share one grid, so
/// they can never place two units on one tile.
fn spawn_team_units(
    spawn: &mut SpawnContext<'_>,
    team: u8,
    center_x: i32,
    count: i32,
    kind: UnitKind,
    health: i32,
) {
    for _ in 0..count {
        let drawn = Position::new(
            (center_x + spawn.sim.random_range(-SPAWN_SPREAD..=SPAWN_SPREAD))
                .clamp(SPAWN_MARGIN, MAP_W - 2),
            (SPAWN_Y + spawn.sim.random_range(-SPAWN_SPREAD..=SPAWN_SPREAD))
                .clamp(SPAWN_MARGIN, MAP_H - 2),
        );
        let position = spawn
            .placement
            .free_tile_near(drawn)
            .expect("the map has room for the starting armies");
        let stable = take_stable_id(&mut spawn.identity.next_id);
        let entity = spawn_unit_entity(
            spawn.ecs,
            position,
            Velocity::default(),
            Health::new(health),
            Team(team),
            kind,
            stable,
        );
        track_entity(&mut spawn.identity.index, stable, entity);
        if !spawn.placement.place_unit(entity, position) {
            debug_assert!(false, "initial spawn placed two units on one tile");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_rally_areas_never_share_a_tile() {
        let mut game = Game::empty(0x5A1);
        game.scratch.placement.clear();
        {
            let Game {
                sim,
                ecs,
                identity,
                scratch,
                ..
            } = &mut game;
            let mut spawn = SpawnContext {
                sim,
                ecs,
                identity,
                placement: &mut scratch.placement,
            };
            // Both teams rally around the same centre.
            spawn_team_units(
                &mut spawn,
                PLAYER_TEAM,
                60,
                200,
                UnitKind::Infantry,
                INFANTRY_HEALTH,
            );
            spawn_team_units(&mut spawn, 1, 60, 200, UnitKind::Infantry, INFANTRY_HEALTH);
        }

        assert!(game.scratch.placement.rebuild(&game.ecs).is_empty());
        let mut positions: Vec<(i32, i32)> = game
            .ecs
            .query::<(&Position, &UnitKind)>()
            .iter()
            .map(|(pos, _)| (pos.x, pos.y))
            .collect();
        let count = positions.len();
        positions.sort_unstable();
        positions.dedup();
        assert_eq!(positions.len(), count, "two units shared a tile");
    }
}
