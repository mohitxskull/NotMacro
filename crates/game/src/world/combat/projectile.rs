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
use crate::world::scratch::{block_index, SpatialEntry};
use crate::world::{AttackCooldown, Game, Order, Projectile, StableId, Team, UnitKind, TEAM_COUNT};

mod targeting;

use targeting::{integer_sqrt, nearest_enemy, QueryRect};

const ACQUIRE_SIGHT: i32 = 24;
/// Projectile speed in 1/16 tile units per tick (4 tiles/tick).
const PROJECTILE_SPEED_FX: i64 = 64;
const PROJECTILE_TTL: u32 = 32;
/// Impact radius in 1/16 tile units.
const HIT_RADIUS_FX: i64 = 14;

/// Folds one candidate entry into the running nearest-hit minimum.
fn consider_hit_entry(
    entry: &SpatialEntry,
    projectile: &Projectile,
    hit: &mut Option<(i64, Entity)>,
) {
    if entry.team == projectile.team {
        return;
    }
    let dx = entry.pos.x as i64 * 16 - projectile.fx as i64;
    let dy = entry.pos.y as i64 * 16 - projectile.fy as i64;
    let dist_sq = dx * dx + dy * dy;
    if dist_sq <= HIT_RADIUS_FX * HIT_RADIUS_FX {
        let candidate = (dist_sq, entry.entity);
        if hit.is_none_or(|current| candidate < current) {
            *hit = Some(candidate);
        }
    }
}

impl Game {
    /// Number of live projectiles.
    pub fn projectile_count(&self) -> usize {
        self.ecs.query::<(&Projectile,)>().iter().count()
    }

    /// Refills the persistent dense spatial grid from units and buildings.
    ///
    /// Buckets are cleared (not dropped), so after the first tick the grid is
    /// rebuilt entirely from the same allocations. Entries are pushed in ECS
    /// query order; every consumer picks a minimum with a total-order
    /// tie-break, so bucket order cannot change the simulation outcome.
    pub(crate) fn build_spatial_grid(&mut self) {
        let Self { ecs, scratch, .. } = self;
        scratch.spatial.clear();
        scratch.spatial_team_blocks.fill(0);
        for (entity, stable, pos, team, _) in ecs
            .query::<(Entity, &StableId, &Position, &Team, &UnitKind)>()
            .iter()
        {
            // A team byte that survived a corrupt save must never index the
            // per-team table out of bounds; the load path rejects it, and this
            // checked lookup makes the runtime safe even if one slips in.
            let Some(team_index) = team.index() else {
                debug_assert!(false, "unknown team {team:?} in spatial grid");
                continue;
            };
            scratch.spatial.insert(
                (pos.x, pos.y),
                SpatialEntry {
                    entity,
                    stable: *stable,
                    pos: *pos,
                    team: *team,
                },
            );
            scratch.spatial_team_blocks[block_index(pos.x, pos.y) * TEAM_COUNT + team_index] += 1;
        }
        for (entity, stable, pos, team, _) in ecs
            .query::<(Entity, &StableId, &Position, &Team, &Building)>()
            .iter()
        {
            let Some(team_index) = team.index() else {
                debug_assert!(false, "unknown team {team:?} in spatial grid");
                continue;
            };
            scratch.spatial.insert(
                (pos.x, pos.y),
                SpatialEntry {
                    entity,
                    stable: *stable,
                    pos: *pos,
                    team: *team,
                },
            );
            scratch.spatial_team_blocks[block_index(pos.x, pos.y) * TEAM_COUNT + team_index] += 1;
        }
        scratch.spatial.finish();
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

            // Units and buildings are all valid attack targets. Filling this
            // table first lets the decision pass look a target up in O(1).
            scratch.positions.begin();
            for (stable, pos) in ecs
                .query::<(&StableId, &Position, &UnitKind)>()
                .iter()
                .map(|(stable, pos, _)| (*stable, *pos))
            {
                scratch.positions.insert(stable.get() as usize, pos);
            }
            for (stable, pos) in ecs
                .query::<(&StableId, &Position, &Building)>()
                .iter()
                .map(|(stable, pos, _)| (*stable, *pos))
            {
                scratch.positions.insert(stable.get() as usize, pos);
            }

            scratch.new_orders.clear();
            scratch.cooldowns.clear();
            scratch.shots.clear();

            // Cooldowns tick down for every unit: one bulk sequential pass
            // instead of a per-entity write-back. Shooters get their reset
            // queued below, which overwrites this decrement exactly as before.
            for cooldown in ecs.query_mut::<&mut AttackCooldown>() {
                cooldown.0 = cooldown.0.saturating_sub(1);
            }

            // Decisions are written per entity, so iteration order cannot
            // change the resulting state. Shots are re-sorted by shooter id
            // before spawning, so projectile ids stay in the historical
            // stable-id order.
            for (entity, stable, pos, team, kind, order, cooldown) in ecs
                .query::<(
                    Entity,
                    &StableId,
                    &Position,
                    &Team,
                    &UnitKind,
                    &Order,
                    &AttackCooldown,
                )>()
                .iter()
            {
                match *order {
                    Order::Attack { entity: target } => {
                        match scratch.positions.get(target.get() as usize) {
                            None => scratch.new_orders.push((entity, Order::Idle)),
                            Some(target_pos) => {
                                let range = attack_range(*kind) as i64;
                                let distance = pos.distance_squared(target_pos);
                                if distance > (range * 2) * (range * 2) {
                                    scratch.new_orders.push((entity, Order::Idle));
                                } else if distance <= range * range && cooldown.0 == 0 {
                                    scratch.shots.push((*stable, *pos, target, *team, *kind));
                                    scratch.cooldowns.push((entity, attack_cooldown(*kind)));
                                }
                            }
                        }
                    }
                    Order::Idle | Order::MoveTo { .. } => {
                        if let Some(target) = nearest_enemy(
                            *pos,
                            *team,
                            &scratch.spatial,
                            &scratch.spatial_team_blocks,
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
            scratch.shots.sort_unstable_by_key(|shot| shot.0);
            for index in 0..scratch.shots.len() {
                let (_, origin, target, team, kind) = scratch.shots[index];
                let target_pos = scratch
                    .positions
                    .get(target.get() as usize)
                    .unwrap_or(origin);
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

        scratch.impacts.clear();
        scratch.expired.clear();

        // Update projectiles in place from one archetype-ordered query: no
        // snapshot vector, no sort and no per-entity write-back pass. Homing
        // uses the position table built earlier this tick (every attackable
        // target), which is exactly the set the identity index resolved to.
        for (entity, stable, position, stored_velocity, stored_projectile) in ecs.query_mut::<(
            Entity,
            &StableId,
            &mut Position,
            &mut Velocity,
            &mut Projectile,
        )>() {
            let mut velocity = *stored_velocity;
            let mut projectile = *stored_projectile;
            projectile.ttl = projectile.ttl.saturating_sub(1);

            // Gentle homing toward the original target, integer-only.
            if let Some(target_pos) = scratch.positions.get(projectile.target.get() as usize) {
                let dx = target_pos.x as i64 * 16 - projectile.fx as i64;
                let dy = target_pos.y as i64 * 16 - projectile.fy as i64;
                let dist_sq = dx * dx + dy * dy;
                if dist_sq > 0 {
                    let dist = integer_sqrt(dist_sq).max(1);
                    velocity.dx = (dx * PROJECTILE_SPEED_FX / dist) as i32;
                    velocity.dy = (dy * PROJECTILE_SPEED_FX / dist) as i32;
                }
            }

            projectile.fx = projectile.fx.wrapping_add(velocity.dx);
            projectile.fy = projectile.fy.wrapping_add(velocity.dy);
            let new_pos = Position::new(projectile.fx >> 4, projectile.fy >> 4);

            let mut hit: Option<(i64, Entity)> = None;
            let geometry = scratch.spatial.grid();
            let rect = QueryRect::around(new_pos);
            let (cx, cy) = geometry.cell_coords(new_pos.x, new_pos.y);
            let max_ring = rect.max_ring(cx, cy);
            // Per-cell body shared by the sparse and dense traversals.
            let consider = |cell: usize, hit: &mut Option<(i64, Entity)>| {
                let (cell_x, cell_y) = geometry.cell_xy(cell);
                if !rect.contains(cell_x, cell_y) {
                    return;
                }
                let bound = hit.map_or(HIT_RADIUS_FX * HIT_RADIUS_FX, |(distance, _)| distance);
                if geometry.cell_distance_fixed_sq(projectile.fx, projectile.fy, cell_x, cell_y)
                    > bound
                {
                    return;
                }
                for entry in scratch.spatial.cell(cell) {
                    consider_hit_entry(entry, &projectile, hit);
                }
            };
            // Sparse grids: scan the occupied cells. Dense grids: ring walk,
            // which prunes whole cells by distance.
            let ring_cells = (2 * max_ring + 1) as usize * (2 * max_ring + 1) as usize;
            if scratch.spatial.occupied().len() * 2 < ring_cells {
                scratch.spatial.for_each_in_rect(rect.cell_rect(), |entry| {
                    consider_hit_entry(entry, &projectile, &mut hit);
                });
            } else {
                for ring in 0..=max_ring {
                    let lower = ((ring - 1).max(0) * geometry.cell_size() * 16) as i64;
                    let bound = hit.map_or(HIT_RADIUS_FX * HIT_RADIUS_FX, |(distance, _)| distance);
                    if lower * lower > bound {
                        break;
                    }
                    geometry.for_each_cell_in_ring(cx, cy, ring, |cell| consider(cell, &mut hit));
                }
            }

            if let Some((_, target)) = hit {
                scratch.impacts.push((target, projectile.damage, new_pos));
                projectile.ttl = 0;
            }

            if projectile.ttl == 0 {
                scratch.expired.push((entity, *stable));
            } else {
                *position = new_pos;
                *stored_velocity = velocity;
                *stored_projectile = projectile;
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

        // Despawn expired projectiles in ascending entity order.
        scratch
            .expired
            .sort_unstable_by_key(|(entity, _)| entity.to_bits().get());
        for &(entity, stable) in &scratch.expired {
            identity.index.remove(stable);
            let _ = ecs.despawn(entity);
        }
    }
}
