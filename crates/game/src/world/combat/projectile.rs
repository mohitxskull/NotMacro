//! Target acquisition, shots and projectile flight.
//!
//! All per-tick working sets live in [`Scratch`](crate::world::scratch::Scratch)
//! and are cleared/reused instead of reallocated.

use notmacro_engine::prelude::EntityHandle as Entity;
use notmacro_engine::prelude::{Health, Position, Velocity};

use super::damage::{attack_cooldown, attack_damage, attack_range, unit_kind_code};
use crate::world::buildings::Building;
use crate::world::events::GameEvent;
use crate::world::identity::{take_stable_id, track_entity};
use crate::world::scratch::{
    collect_nearby_unsorted, ProjectileRow, Scratch, SpatialEntry, UnitSnapshot,
};
use crate::world::{AttackCooldown, Game, Order, Projectile, StableId, Team, UnitKind};

const ACQUIRE_SIGHT: i32 = 24;
/// Projectile speed in 1/16 tile units per tick (4 tiles/tick).
const PROJECTILE_SPEED_FX: i64 = 64;
const PROJECTILE_TTL: u32 = 32;
/// Impact radius in 1/16 tile units.
const HIT_RADIUS_FX: i64 = 14;

impl Game {
    /// Number of live projectiles.
    pub fn projectile_count(&self) -> usize {
        self.ecs.query::<(&Projectile,)>().iter().count()
    }

    /// Refills the persistent dense spatial grid from units and buildings.
    ///
    /// Buckets are cleared (not dropped), so after the first tick the grid is
    /// rebuilt entirely from the same allocations.
    pub(crate) fn build_spatial_grid(&mut self) {
        let Self { ecs, scratch, .. } = self;
        for bucket in &mut scratch.spatial {
            bucket.clear();
        }
        scratch.spatial_entries.clear();
        scratch.spatial_entries.extend(
            ecs.query::<(Entity, &StableId, &Position, &Team, &UnitKind)>()
                .iter()
                .map(|(entity, stable, pos, team, _)| SpatialEntry {
                    entity,
                    stable: *stable,
                    pos: *pos,
                    team: *team,
                }),
        );
        scratch.spatial_entries.extend(
            ecs.query::<(Entity, &StableId, &Position, &Team, &Building)>()
                .iter()
                .map(|(entity, stable, pos, team, _)| SpatialEntry {
                    entity,
                    stable: *stable,
                    pos: *pos,
                    team: *team,
                }),
        );
        scratch.spatial_entries.sort_by_key(|entry| entry.stable);
        for index in 0..scratch.spatial_entries.len() {
            let entry = scratch.spatial_entries[index];
            let cell = Scratch::cell_index(entry.pos.x, entry.pos.y);
            scratch.spatial[cell].push(entry);
        }
    }

    pub(crate) fn combat_system(&mut self) {
        {
            let Self {
                ecs,
                scratch,
                events,
                identity,
                ..
            } = self;

            scratch.unit_snapshot.clear();
            scratch.unit_snapshot.extend(
                ecs.query::<(
                    Entity,
                    &StableId,
                    &Position,
                    &Team,
                    &UnitKind,
                    &Health,
                    &Order,
                    &AttackCooldown,
                )>()
                .iter()
                .map(|(e, stable, p, t, k, h, o, cd)| (e, *stable, *p, *t, *k, *h, *o, *cd)),
            );
            scratch
                .unit_snapshot
                .sort_by_key(|row: &UnitSnapshot| row.1);

            // Units and buildings are all valid attack targets.
            scratch.positions.clear();
            for index in 0..scratch.unit_snapshot.len() {
                let (_, stable, pos, ..) = scratch.unit_snapshot[index];
                scratch.positions.insert(stable, pos);
            }
            scratch.building_positions.clear();
            scratch.building_positions.extend(
                ecs.query::<(Entity, &StableId, &Position, &Building)>()
                    .iter()
                    .map(|(_, stable, pos, _)| (*stable, *pos)),
            );
            scratch
                .building_positions
                .sort_by_key(|(stable, _)| *stable);
            for index in 0..scratch.building_positions.len() {
                let (stable, pos) = scratch.building_positions[index];
                scratch.positions.insert(stable, pos);
            }

            scratch.new_orders.clear();
            scratch.cooldowns.clear();
            scratch.shots.clear();

            for index in 0..scratch.unit_snapshot.len() {
                let (entity, _stable, pos, team, kind, _health, order, cooldown) =
                    scratch.unit_snapshot[index];
                let next_cd = cooldown.0.saturating_sub(1);
                scratch.cooldowns.push((entity, next_cd));
                match order {
                    Order::Attack { entity: target } => match scratch.positions.get(&target) {
                        None => scratch.new_orders.push((entity, Order::Idle)),
                        Some(&target_pos) => {
                            let range = attack_range(kind) as i64;
                            let distance = pos.distance_squared(target_pos);
                            if distance > (range * 2) * (range * 2) {
                                scratch.new_orders.push((entity, Order::Idle));
                            } else if distance <= range * range && cooldown.0 == 0 {
                                scratch.shots.push((pos, target, team, kind));
                                scratch.cooldowns.push((entity, attack_cooldown(kind)));
                            }
                        }
                    },
                    Order::Idle | Order::MoveTo { .. } => {
                        if let Some(target) = nearest_enemy(
                            pos,
                            team,
                            &scratch.spatial,
                            &mut scratch.nearby,
                            ACQUIRE_SIGHT,
                        ) {
                            scratch
                                .new_orders
                                .push((entity, Order::Attack { entity: target }));
                        }
                    }
                }
            }

            for &(entity, order) in &scratch.new_orders {
                if let Ok(mut current) = ecs.get_mut::<Order>(entity) {
                    *current = order;
                }
            }
            for &(entity, value) in &scratch.cooldowns {
                if let Ok(mut current) = ecs.get_mut::<AttackCooldown>(entity) {
                    current.0 = value;
                }
            }

            // Spawn projectiles (no hecs query is alive at this point).
            for index in 0..scratch.shots.len() {
                let (origin, target, team, kind) = scratch.shots[index];
                let target_pos = scratch.positions.get(&target).copied().unwrap_or(origin);
                let dx = target_pos.x as i64 - origin.x as i64;
                let dy = target_pos.y as i64 - origin.y as i64;
                let dist_sq = dx * dx + dy * dy;
                if dist_sq == 0 {
                    continue;
                }
                let dist = integer_sqrt(dist_sq).max(1);
                let velocity = Velocity {
                    dx: (dx * PROJECTILE_SPEED_FX / dist) as i32,
                    dy: (dy * PROJECTILE_SPEED_FX / dist) as i32,
                };
                let projectile = Projectile {
                    damage: attack_damage(kind),
                    team,
                    ttl: PROJECTILE_TTL,
                    target,
                    fx: origin.x * 16,
                    fy: origin.y * 16,
                };
                let stable = take_stable_id(&mut identity.next_id);
                let entity = ecs.spawn((origin, velocity, projectile, stable));
                track_entity(&mut identity.index, stable, entity);
                events.push(GameEvent::Shoot {
                    x: origin.x as f32,
                    y: origin.y as f32,
                    kind: unit_kind_code(kind),
                });
            }
        }

        self.projectile_system();
    }

    fn projectile_system(&mut self) {
        let Self {
            ecs,
            scratch,
            events,
            identity,
            ..
        } = self;

        scratch.projectiles.clear();
        scratch.projectiles.extend(
            ecs.query::<(Entity, &Position, &Velocity, &Projectile)>()
                .iter()
                .map(|(e, p, v, proj)| (e, *p, *v, *proj)),
        );
        scratch
            .projectiles
            .sort_by_key(|row: &ProjectileRow| row.0.to_bits().get());

        scratch.impacts.clear();
        scratch.expired.clear();
        scratch.updates.clear();

        for index in 0..scratch.projectiles.len() {
            let (entity, _old_pos, mut velocity, mut projectile) = scratch.projectiles[index];
            projectile.ttl = projectile.ttl.saturating_sub(1);

            // Gentle homing toward the original target, integer-only.
            if let Some(target) = identity.index.get(&projectile.target).copied() {
                if ecs.contains(target) {
                    if let Ok(target_pos) = ecs.get::<Position>(target) {
                        let dx = target_pos.x as i64 * 16 - projectile.fx as i64;
                        let dy = target_pos.y as i64 * 16 - projectile.fy as i64;
                        let dist_sq = dx * dx + dy * dy;
                        if dist_sq > 0 {
                            let dist = integer_sqrt(dist_sq).max(1);
                            velocity.dx = (dx * PROJECTILE_SPEED_FX / dist) as i32;
                            velocity.dy = (dy * PROJECTILE_SPEED_FX / dist) as i32;
                        }
                    }
                }
            }

            projectile.fx = projectile.fx.wrapping_add(velocity.dx);
            projectile.fy = projectile.fy.wrapping_add(velocity.dy);
            let new_pos = Position::new(projectile.fx >> 4, projectile.fy >> 4);

            let mut hit: Option<(i64, Entity)> = None;
            collect_nearby_unsorted(new_pos, &scratch.spatial, &mut scratch.nearby);
            for entry in &scratch.nearby {
                if entry.team == projectile.team {
                    continue;
                }
                let dx = entry.pos.x as i64 * 16 - projectile.fx as i64;
                let dy = entry.pos.y as i64 * 16 - projectile.fy as i64;
                let dist_sq = dx * dx + dy * dy;
                if dist_sq <= HIT_RADIUS_FX * HIT_RADIUS_FX {
                    let candidate = (dist_sq, entry.entity);
                    if hit.is_none_or(|current| candidate < current) {
                        hit = Some(candidate);
                    }
                }
            }

            if let Some((_, target)) = hit {
                scratch.impacts.push((target, projectile.damage, new_pos));
                projectile.ttl = 0;
            }

            if projectile.ttl == 0 {
                scratch.expired.push(entity);
            } else {
                scratch
                    .updates
                    .push((entity, new_pos, velocity, projectile));
            }
        }

        for &(target, damage, at) in &scratch.impacts {
            if let Ok(mut health) = ecs.get_mut::<Health>(target) {
                health.current -= damage;
            }
            events.push(GameEvent::Explosion {
                x: at.x as f32,
                y: at.y as f32,
            });
        }
        for &(entity, pos, velocity, projectile) in &scratch.updates {
            if let Ok(mut current) = ecs.get_mut::<Position>(entity) {
                *current = pos;
            }
            if let Ok(mut current) = ecs.get_mut::<Velocity>(entity) {
                *current = velocity;
            }
            if let Ok(mut current) = ecs.get_mut::<Projectile>(entity) {
                *current = projectile;
            }
        }

        // Equivalent to `despawn_sorted` but keeps the buffer's capacity.
        scratch.expired.sort_by_key(|entity| entity.to_bits().get());
        scratch.expired.dedup();
        for &entity in &scratch.expired {
            let id = ecs.get::<StableId>(entity).ok().map(|id| *id);
            if let Some(id) = id {
                identity.index.remove(&id);
            }
            let _ = ecs.despawn(entity);
        }
    }
}

fn nearest_enemy(
    pos: Position,
    team: Team,
    grid: &[Vec<SpatialEntry>],
    nearby: &mut Vec<SpatialEntry>,
    range: i32,
) -> Option<StableId> {
    collect_nearby_unsorted(pos, grid, nearby);
    // Best candidate tracked inline: no extra allocation and no full sort.
    let mut best: Option<(i64, StableId)> = None;
    let limit = range as i64 * range as i64;
    for entry in nearby.iter() {
        if entry.team == team {
            continue;
        }
        let distance = pos.distance_squared(entry.pos);
        if distance > limit {
            continue;
        }
        let candidate = (distance, entry.stable);
        if best.is_none_or(|current| {
            candidate.0 < current.0 || (candidate.0 == current.0 && candidate.1 < current.1)
        }) {
            best = Some(candidate);
        }
    }
    best.map(|(_, stable)| stable)
}

/// Integer square root (floor) via Newton's method. No floating point.
fn integer_sqrt(value: i64) -> i64 {
    if value <= 0 {
        return 0;
    }
    // Work in `u64`: `x + value / x` can exceed `i64::MAX` for inputs near
    // `i64::MAX` (reachable from crafted save data), which overflowed the old
    // `(x + 1) / 2` seed in debug builds. The result is at most `u32::MAX`.
    let value = value as u64;
    let mut x = value;
    let mut y = x / 2 + 1;
    while y < x {
        x = y;
        y = (x + value / x) / 2;
    }
    x as i64
}

#[cfg(test)]
mod tests {
    use super::integer_sqrt;

    #[test]
    fn integer_sqrt_handles_huge_inputs() {
        assert_eq!(integer_sqrt(0), 0);
        assert_eq!(integer_sqrt(1), 1);
        assert_eq!(integer_sqrt(99), 9);

        // Near `i64::MAX`: the old `(x + 1) / 2` seed overflowed here.
        let huge = i64::MAX;
        let root = integer_sqrt(huge);
        assert_eq!(root, 3_037_000_499);
        assert!((root as i128).pow(2) <= huge as i128);
        assert!((root as i128 + 1).pow(2) > huge as i128);
    }
}
