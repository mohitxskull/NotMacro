//! Weapon stats and dead-entity cleanup.

use notmacro_engine::prelude::EntityHandle as Entity;
use notmacro_engine::prelude::{Health, Position};

use crate::world::buildings::Building;
use crate::world::events::{BuildEvent, GameEvent};
use crate::world::{Game, Projectile, Team, UnitKind};

const INFANTRY_RANGE: i32 = 7;
const TANK_RANGE: i32 = 13;
const INFANTRY_DAMAGE: i32 = 7;
const TANK_DAMAGE: i32 = 20;
const INFANTRY_COOLDOWN: u32 = 24;
const TANK_COOLDOWN: u32 = 60;

impl Game {
    pub(crate) fn cleanup_system(&mut self) {
        {
            let Self {
                ecs,
                scratch,
                events,
                build_events,
                ..
            } = self;

            scratch.dead_units.clear();
            scratch.dead_units.extend(
                ecs.query::<(Entity, &Position, &Health, &Team, &UnitKind)>()
                    .iter()
                    .filter(|(_, _, health, _, _)| health.is_dead())
                    .map(|(e, p, _, t, k)| (e, *p, *t, *k)),
            );
            scratch
                .dead_units
                .sort_unstable_by_key(|row| row.0.to_bits().get());

            scratch.dead_projectiles.clear();
            scratch.dead_projectiles.extend(
                ecs.query::<(Entity, &Projectile)>()
                    .iter()
                    .filter(|(_, projectile)| projectile.ttl == 0)
                    .map(|(entity, _)| entity),
            );

            scratch.dead_buildings.clear();
            scratch.dead_buildings.extend(
                ecs.query::<(Entity, &Position, &Health, &Building)>()
                    .iter()
                    .filter(|(_, _, health, _)| health.is_dead())
                    .map(|(entity, pos, _, building)| (entity, *pos, *building)),
            );
            scratch
                .dead_buildings
                .sort_unstable_by_key(|row| row.0.to_bits().get());

            scratch.despawn.clear();
            for index in 0..scratch.dead_units.len() {
                scratch.despawn.push(scratch.dead_units[index].0);
            }
            scratch
                .despawn
                .extend(scratch.dead_projectiles.iter().copied());
            for index in 0..scratch.dead_buildings.len() {
                scratch.despawn.push(scratch.dead_buildings[index].0);
            }
            // Same order/duplicate handling as `Ecs::despawn_sorted`, without
            // consuming the reusable buffer.
            scratch
                .despawn
                .sort_unstable_by_key(|entity| entity.to_bits().get());
            scratch.despawn.dedup();

            for &(_, pos, _team, _kind) in &scratch.dead_units {
                events.push(GameEvent::UnitDied {
                    x: pos.x as f32,
                    y: pos.y as f32,
                });
            }
            for &(_, pos, building) in &scratch.dead_buildings {
                build_events.push(BuildEvent::BuildingDestroyed {
                    team: building.team(),
                    x: pos.x as f32,
                    y: pos.y as f32,
                    kind: building.kind().code(),
                });
            }
        }

        // Despawn outside the disjoint-field borrow so the stable-id index is
        // updated through the same tracked path as every other removal.
        let mut despawn = std::mem::take(&mut self.scratch.despawn);
        for &entity in &despawn {
            self.despawn_tracked(entity);
        }
        despawn.clear();
        self.scratch.despawn = despawn;
    }
}

pub(crate) fn attack_range(kind: UnitKind) -> i32 {
    match kind {
        UnitKind::Infantry => INFANTRY_RANGE,
        UnitKind::Tank => TANK_RANGE,
    }
}

pub(super) fn attack_damage(kind: UnitKind) -> i32 {
    match kind {
        UnitKind::Infantry => INFANTRY_DAMAGE,
        UnitKind::Tank => TANK_DAMAGE,
    }
}

pub(super) fn attack_cooldown(kind: UnitKind) -> u32 {
    match kind {
        UnitKind::Infantry => INFANTRY_COOLDOWN,
        UnitKind::Tank => TANK_COOLDOWN,
    }
}

/// Audio-facing unit code: `0` infantry, `1` tank.
pub(super) fn unit_kind_code(kind: UnitKind) -> u8 {
    match kind {
        UnitKind::Infantry => 0,
        UnitKind::Tank => 1,
    }
}
