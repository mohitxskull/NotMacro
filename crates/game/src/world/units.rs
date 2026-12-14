//! Unit spawning and roster helpers.

use notmacro_engine::ecs::EntityHandle as Entity;
use notmacro_engine::ecs::{Ecs, Health, Position, Velocity};

use super::identity::{take_stable_id, track_entity};
use super::map::{MAP_H, MAP_W};
use super::{AttackCooldown, Game, Order, Selected, StableId, Team, UnitKind};

/// Player (human) team id.
pub const PLAYER_TEAM: u8 = 0;

const INFANTRY_HEALTH: i32 = 60;
const TANK_HEALTH: i32 = 160;
const PER_TEAM_INFANTRY: i32 = 75;
const PER_TEAM_TANKS: i32 = 75;

/// Maximum hit points for a freshly built unit.
pub(super) fn unit_health(kind: UnitKind) -> i32 {
    match kind {
        UnitKind::Infantry => INFANTRY_HEALTH,
        UnitKind::Tank => TANK_HEALTH,
    }
}

/// Spawns a fully equipped unit entity and returns its handle.
///
/// Replaces the old engine-side `Ecs::spawn_unit`: the component bundle is
/// RTS-specific, so the helper lives here now that the engine ECS is generic.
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
        AttackCooldown(0),
        stable,
    ))
}

impl Game {
    /// Number of living units.
    pub fn unit_count(&self) -> usize {
        self.ecs.query::<(&Position, &UnitKind)>().iter().count()
    }

    /// Spawns one fully equipped unit at `pos` (the production spawn path).
    pub(super) fn spawn_unit_at(&mut self, team: u8, kind: UnitKind, pos: Position) {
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
    }

    pub(super) fn spawn_armies(&mut self) {
        // Disjoint-field borrows: counting RNG methods from `sim`, entities
        // from `ecs`. Going through the methods keeps the draw counter (and
        // therefore the RNG fingerprint) accurate.
        let Self {
            sim, ecs, identity, ..
        } = self;

        for team in [PLAYER_TEAM, 1u8] {
            let center_x = if team == PLAYER_TEAM { 96 } else { 160 };
            for _ in 0..PER_TEAM_INFANTRY {
                let x = (center_x + sim.random_range(-28..=28)).clamp(1, MAP_W - 2);
                let y = (MAP_H / 2 + sim.random_range(-28..=28)).clamp(1, MAP_H - 2);
                let stable = take_stable_id(&mut identity.next_id);
                let entity = spawn_unit_entity(
                    ecs,
                    Position::new(x, y),
                    Velocity::default(),
                    Health::new(INFANTRY_HEALTH),
                    Team(team),
                    UnitKind::Infantry,
                    stable,
                );
                track_entity(&mut identity.index, stable, entity);
            }
            for _ in 0..PER_TEAM_TANKS {
                let x = (center_x + sim.random_range(-28..=28)).clamp(1, MAP_W - 2);
                let y = (MAP_H / 2 + sim.random_range(-28..=28)).clamp(1, MAP_H - 2);
                let stable = take_stable_id(&mut identity.next_id);
                let entity = spawn_unit_entity(
                    ecs,
                    Position::new(x, y),
                    Velocity::default(),
                    Health::new(TANK_HEALTH),
                    Team(team),
                    UnitKind::Tank,
                    stable,
                );
                track_entity(&mut identity.index, stable, entity);
            }
        }
    }
}
