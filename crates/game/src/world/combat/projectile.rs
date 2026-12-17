//! Target acquisition, shots and projectile flight.
//!
//! All per-tick working sets live in [`Scratch`](crate::world::scratch::Scratch)
//! and are cleared/reused instead of reallocated.
//!
//! Engagement policy as implemented here (`r` is the unit's firing range and
//! `p = max(r, VISION)` its perception radius):
//!
//! | intent         | acquires | retains | chases | fires |
//! |----------------|----------|---------|--------|-------|
//! | `Idle`         | `p`      | `2r`    | yes    | yes   |
//! | `AttackMoveTo` | `p`      | `2r`    | yes    | yes   |
//! | `MoveTo`       | `r`      | `r`     | never  | yes   |
//! | `Hold`         | `p`      | `r`     | never  | yes   |
//!
//! Acquisition and shots require line of sight: opaque terrain (forest) or a
//! building tile blocks. There is no radar or team spotting, so a unit only
//! targets what it can actually see. `p <= 2r`, so a chasing unit never
//! acquires a target it would immediately drop. Non-chasing units retain only
//! what they can fire at, so a stale distant target cannot block retaliation;
//! once cleared, acquisition deterministically re-picks the nearest visible
//! enemy, so the written target does not flip between ticks.

use notmacro_engine::prelude::EntityHandle as Entity;
use notmacro_engine::prelude::{Health, Position, Velocity};

use super::damage::{attack_cooldown, attack_damage, attack_range, unit_kind_code};
use crate::world::buildings::Building;
use crate::world::events::GameEvent;
use crate::world::fog::VISION;
use crate::world::identity::{take_stable_id, track_entity};
use crate::world::map::{in_bounds, tile_index, tile_occludes};
use crate::world::scratch::{block_index, SpatialEntry};
use crate::world::{
    AttackCooldown, CombatTarget, Game, Order, Projectile, StableId, Team, UnitKind, TEAM_COUNT,
};

mod hit;
mod homing;
mod targeting;

use hit::nearest_swept_hit;
use homing::homing_velocity;
use targeting::{integer_sqrt, line_of_sight, nearest_enemy, QueryRect};

/// Farthest a unit perceives an enemy: `max(attack_range, VISION)`.
///
/// Sight is the base perception radius, extended only when the weapon outranges
/// it (the tank's 13-tile gun against a 12-tile sight). Infantry 12, tank 13.
/// This is the acquisition radius of intents that chase; it is always inside
/// the 2x-range chase cap, so an acquired target is never dropped immediately.
fn acquire_radius(kind: UnitKind) -> i32 {
    let range = attack_range(kind);
    // Retain is `2 * range`: acquiring beyond it would drop the target at once.
    debug_assert!(range.max(VISION) <= 2 * range, "sight outruns {kind:?}");
    range.max(VISION)
}

/// Projectile speed in 1/16 tile units per tick (4 tiles/tick).
const PROJECTILE_SPEED_FX: i64 = 64;
const PROJECTILE_TTL: u32 = 32;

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
    ///
    /// The index is fused into cell order after the rebuild, so cell scans walk
    /// contiguous memory. That is the measured winner at 300k: the retained
    /// incremental path (`SpatialIndex::begin_update`) made `build_spatial_grid`
    /// 66% slower, so the engine API remains for low-churn callers but the game
    /// does not use it.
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
        scratch.spatial.finish_compact();
    }

    pub(crate) fn combat_system(&mut self) {
        {
            let Self {
                ecs,
                scratch,
                events,
                identity,
                world,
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
                scratch.positions.insert(stable.get(), pos);
            }
            for (stable, pos) in ecs
                .query::<(&StableId, &Position, &Building)>()
                .iter()
                .map(|(stable, pos, _)| (*stable, *pos))
            {
                scratch.positions.insert(stable.get(), pos);
            }

            // Per-tile sight blockers for this pass, matching
            // `Game::blocks_sight`: opaque terrain (forest) plus every building
            // tile. The fog pass keeps the same information but runs after
            // combat, so its state is a tick stale; rebuilding a flat table is
            // cheap and makes each line-of-sight step one indexed read.
            for (index, &tile) in world.tiles.iter().enumerate() {
                scratch.combat_opaque[index] = tile_occludes(tile);
            }
            for (pos, _) in ecs.query::<(&Position, &Building)>().iter() {
                if in_bounds(pos.x, pos.y) {
                    scratch.combat_opaque[tile_index(pos.x, pos.y)] = true;
                }
            }

            // There is no radar or team spotting: a unit only targets what it
            // can actually see.
            let opaque: &[bool] = &scratch.combat_opaque;
            let occluded = move |x: i32, y: i32| in_bounds(x, y) && opaque[tile_index(x, y)];

            scratch.new_targets.clear();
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
            // stable-id order. The order itself is never written here: only
            // the separate `CombatTarget` component changes.
            for (entity, stable, pos, team, kind, order, target, cooldown) in ecs
                .query::<(
                    Entity,
                    &StableId,
                    &Position,
                    &Team,
                    &UnitKind,
                    &Order,
                    &CombatTarget,
                    &AttackCooldown,
                )>()
                .iter()
            {
                let range = i64::from(attack_range(*kind));
                let chase_cap = range * 2;
                let mut current = target.0;

                // Retain radius per intent: intents that chase keep a target
                // out to the chase cap they would pursue; non-chasing intents
                // (`MoveTo`, `Hold`) keep one only while they can fire at it, so
                // a stale distant target can never block retaliation.
                let retain = match *order {
                    Order::Idle | Order::AttackMoveTo { .. } => chase_cap,
                    Order::MoveTo { .. } | Order::Hold => range,
                };

                // Retain only a live, visible target inside the retain radius;
                // fire when it is also inside firing range.
                if let Some(id) = current {
                    match scratch.positions.get(id.get()) {
                        None => current = None,
                        Some(target_pos) => {
                            let distance = pos.distance_squared(target_pos);
                            if distance > retain * retain
                                || !line_of_sight(*pos, target_pos, &occluded)
                            {
                                current = None;
                            } else if distance <= range * range && cooldown.0 == 0 {
                                scratch.shots.push((*stable, *pos, id, *team, *kind));
                                scratch.cooldowns.push((entity, attack_cooldown(*kind)));
                            }
                        }
                    }
                }

                // Acquire only with no usable target. Chasing intents search
                // the unit's perception radius (always inside their chase cap).
                // `MoveTo` keeps travelling and only engages what it can fire
                // at; `Hold` never chases but may look across perception, then
                // re-evaluates it every tick because it only retains in range.
                if current.is_none() {
                    let acquire = match *order {
                        Order::MoveTo { .. } => attack_range(*kind),
                        Order::Hold | Order::Idle | Order::AttackMoveTo { .. } => {
                            acquire_radius(*kind)
                        }
                    };
                    current = nearest_enemy(
                        *pos,
                        *team,
                        &scratch.spatial,
                        &scratch.spatial_team_blocks,
                        acquire,
                        &occluded,
                    );
                }

                if current != target.0 {
                    scratch.new_targets.push((entity, CombatTarget(current)));
                }
            }

            for &(entity, target) in &scratch.new_targets {
                if let Ok(mut current) = ecs.get_mut::<CombatTarget>(entity) {
                    *current = target;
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
                let target_pos = scratch.positions.get(target.get()).unwrap_or(origin);
                let dx = target_pos.x as i64 - origin.x as i64;
                let dy = target_pos.y as i64 - origin.y as i64;
                let dist_sq = dx * dx + dy * dy;
                // A zero-distance shot (shooter and target on the same tile)
                // is still spawned: it hits in this tick's projectile pass at
                // distance zero. Skipping it would consume the shooter's
                // cooldown for no damage.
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
            if let Some(target_pos) = scratch.positions.get(projectile.target.get()) {
                if let Some(homing) = homing_velocity(projectile.fx, projectile.fy, target_pos) {
                    velocity = homing;
                }
            }

            let from = (projectile.fx, projectile.fy);
            projectile.fx = projectile.fx.wrapping_add(velocity.dx);
            projectile.fy = projectile.fy.wrapping_add(velocity.dy);
            let new_pos = Position::new(projectile.fx >> 4, projectile.fy >> 4);

            let rect = QueryRect::around(new_pos);
            let hit = nearest_swept_hit(
                &scratch.spatial,
                rect,
                from,
                (projectile.fx, projectile.fy),
                projectile.team,
            );

            if let Some((_, _, target)) = hit {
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
                // Saturating: an absurd damage must not wrap into positive
                // health (the cleanup pass only tests for a non-positive value).
                health.current = health.current.saturating_sub(damage);
            }
            events.push(GameEvent::Explosion {
                x: at.x as f32,
                y: at.y as f32,
            });
        }

        // Despawn expired projectiles in ascending stable-id order: the
        // runtime handle order changes after a save is restored.
        scratch.expired.sort_unstable_by_key(|(_, stable)| *stable);
        for &(entity, stable) in &scratch.expired {
            identity.index.remove(stable);
            let _ = ecs.despawn(entity);
        }
    }
}
