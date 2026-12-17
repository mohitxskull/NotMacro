//! Validation of restored state against what the simulation can produce.
//!
//! A save can be structurally perfect and still describe a world the game can
//! never reach. Rejecting those values here keeps a corrupt file from turning
//! into an index-out-of-bounds panic on the next tick, or into an unbounded
//! allocation.
//!
//! The bounds are derived from the simulation, not guessed:
//!
//! * units and buildings only ever live on a map tile (`in_bounds` guards
//!   spawning, movement and building placement), and move targets are clamped
//!   to the map by [`Game::issue_move`](crate::world::Game::issue_move);
//! * a projectile starts on a shooter tile (inside the map), steps at most
//!   [`PROJECTILE_SPEED_FX`] fixed-point units per axis per tick and lives for
//!   at most [`PROJECTILE_MAX_TTL`] ticks, so it can never leave the map plus
//!   that travel margin.

use notmacro_engine::prelude::{Ecs, PersistenceError, Position};

use super::entities::SavedEntity;
use super::PLACEMENT_FORMAT_VERSION;
use crate::world::map::{in_bounds, MAP_H, MAP_W};
use crate::world::placement::Placement;
use crate::world::production::{build_ticks, MAX_QUEUE};
use crate::world::{Projectile, UnitKind};

/// Fixed-point units per tile (`Projectile::fx` is in 1/16 tile units).
const FX_PER_TILE: i32 = 16;
/// Projectile speed in fixed-point units per tick (4 tiles/tick).
///
/// Mirrors the shooting code's speed constant. Each axis component is at most
/// this value because the step is `offset * speed / length` and
/// `length >= |offset|` per axis.
const PROJECTILE_SPEED_FX: i32 = 64;
/// Longest lifetime a projectile is spawned with, in ticks.
const PROJECTILE_MAX_TTL: i32 = 32;
/// Furthest a projectile can travel from its spawn point on one axis.
const PROJECTILE_TRAVEL_FX: i32 = PROJECTILE_SPEED_FX * PROJECTILE_MAX_TTL;

/// Inclusive fixed-point x range a projectile coordinate can occupy.
const fn fx_range() -> (i32, i32) {
    let min = -PROJECTILE_TRAVEL_FX;
    let max = (MAP_W - 1) * FX_PER_TILE + PROJECTILE_TRAVEL_FX;
    (min, max)
}

/// Inclusive fixed-point y range a projectile coordinate can occupy.
const fn fy_range() -> (i32, i32) {
    let min = -PROJECTILE_TRAVEL_FX;
    let max = (MAP_H - 1) * FX_PER_TILE + PROJECTILE_TRAVEL_FX;
    (min, max)
}

fn invalid(reason: &'static str) -> PersistenceError {
    PersistenceError::InvalidState { reason }
}

/// Rejects a unit or building position outside the tilemap.
pub(super) fn tile_position(position: Position) -> Result<Position, PersistenceError> {
    if in_bounds(position.x, position.y) {
        Ok(position)
    } else {
        Err(invalid("entity position is outside the map"))
    }
}

/// Rejects a move target outside the tilemap.
pub(super) fn move_target(x: i32, y: i32) -> Result<(), PersistenceError> {
    if in_bounds(x, y) {
        Ok(())
    } else {
        Err(invalid("move target is outside the map"))
    }
}

/// Rejects projectile fixed-point coordinates (and the tile position derived
/// from them) outside the range the simulation can reach.
pub(super) fn projectile(
    projectile: Projectile,
    position: Position,
) -> Result<(), PersistenceError> {
    let (min_x, max_x) = fx_range();
    let (min_y, max_y) = fy_range();
    if !(min_x..=max_x).contains(&projectile.fx) || !(min_y..=max_y).contains(&projectile.fy) {
        return Err(invalid(
            "projectile coordinate is outside the representable range",
        ));
    }
    // The simulation mirrors the tile position with `fx >> 4`, so the stored
    // position must fit the same range (arithmetic shift = floor for negatives).
    if !(min_x >> 4..=max_x >> 4).contains(&position.x)
        || !(min_y >> 4..=max_y >> 4).contains(&position.y)
    {
        return Err(invalid(
            "projectile position is outside the representable range",
        ));
    }
    Ok(())
}

/// Rejects a stable-id counter that cannot be incremented again.
///
/// Ids are handed out with `*next += 1`, so `u64::MAX` would overflow on the
/// very next spawn. Larger-but-valid counters are harmless: the id-keyed
/// tables are live-sized, so the magnitude of an id costs no storage.
pub(super) fn next_stable_id(next: u64) -> Result<(), PersistenceError> {
    if next == u64::MAX {
        Err(invalid("next stable id would overflow on the next spawn"))
    } else {
        Ok(())
    }
}

/// Rejects cross-entity references to ids that were never allocated.
///
/// A reference is accepted when it is below `next_stable_id`, even if no
/// restored entity carries it. That gap is legitimate persistent state: a
/// projectile may outlive its target (its docs say homing stops when the target
/// disappears) and combat runs before cleanup, so an order can briefly point at
/// an entity despawned in the same tick.
///
/// A target that *is* present must be a plausible combat target: never the
/// unit itself and never an entity of its own team. Targeting only ever picks
/// enemies, so such a save could not have been produced; a despawned target is
/// still tolerated as described above.
pub(super) fn references(
    entities: &[SavedEntity],
    next_stable_id: u64,
) -> Result<(), PersistenceError> {
    for entity in entities {
        if let Some(Some(target)) = entity.combat_target {
            if target.get() >= next_stable_id {
                return Err(invalid("combat target references an unallocated entity id"));
            }
            if target == entity.stable {
                return Err(invalid("combat target is the unit itself"));
            }
            if let Ok(index) = entities.binary_search_by_key(&target, |saved| saved.stable) {
                let saved = &entities[index];
                if let (Some(team), Some(target_team)) = (entity.team, saved.team) {
                    if team == target_team {
                        return Err(invalid("combat target is an allied entity"));
                    }
                }
            }
        }
        if let Some(projectile) = entity.projectile {
            if projectile.target.get() >= next_stable_id {
                return Err(invalid("projectile references an unallocated entity id"));
            }
        }
    }
    Ok(())
}

/// Rejects current-format saves whose entities overlap on the tile grid.
///
/// A unit shares a tile with another unit, or stands inside a building, only
/// if the save was crafted or came from a world the simulation could not
/// produce. Legacy payload versions (3, 4) are tolerated: the old initial spawn
/// sampled tiles with replacement, so those saves legitimately carry overlaps.
/// The placement grid keeps a unit and a building in separate slots, so a
/// tolerated legacy overlap still loads without losing either entity.
pub(super) fn placement(ecs: &Ecs, version: u16) -> Result<(), PersistenceError> {
    if version < PLACEMENT_FORMAT_VERSION {
        return Ok(());
    }
    let mut placement = Placement::new();
    let conflicts = placement.rebuild(ecs);
    if conflicts.units_share_tile > 0 {
        return Err(invalid("two units share a tile"));
    }
    if conflicts.unit_on_building > 0 {
        return Err(invalid("a unit stands on a building tile"));
    }
    if conflicts.buildings_share_tile > 0 {
        return Err(invalid("two buildings share a tile"));
    }
    Ok(())
}

/// Rejects a restored production queue longer than the per-team cap.
///
/// The queue only grows one order per successful [`queue_unit`] call and that
/// path refuses at [`MAX_QUEUE`], so a longer restored queue could never have
/// been produced and would stall (its tail can never drain).
///
/// [`queue_unit`]: crate::world::Game::queue_unit
pub(super) fn queue_len(count: usize) -> Result<(), PersistenceError> {
    if count > MAX_QUEUE {
        Err(invalid("production queue exceeds its cap"))
    } else {
        Ok(())
    }
}

/// Rejects a restored order whose remaining time exceeds its full build time.
///
/// Orders count down from [`build_ticks`] and are popped when they reach zero,
/// so a larger remainder could never have been saved and would stall the queue.
pub(super) fn production_order(kind: UnitKind, remaining: u32) -> Result<(), PersistenceError> {
    if remaining > build_ticks(kind) {
        Err(invalid("production order outlives its build time"))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use notmacro_engine::prelude::{Ecs, Health, Position, Velocity};

    use super::*;
    use crate::world::{Order, StableId, Team};

    fn unit(stable: u64, position: Position, order: Order) -> SavedEntity {
        SavedEntity {
            stable: StableId::new(stable),
            position: Some(position),
            velocity: Some(Velocity::default()),
            health: Some(Health::new(10)),
            team: Some(0),
            unit_kind: Some(0),
            selected: Some(false),
            order: Some(order),
            combat_target: Some(None),
            cooldown: Some(0),
            ..SavedEntity::default()
        }
    }

    fn projectile(stable: u64, fx: i32, fy: i32) -> SavedEntity {
        SavedEntity {
            stable: StableId::new(stable),
            position: Some(Position::new(fx >> 4, fy >> 4)),
            velocity: Some(Velocity::default()),
            projectile: Some(Projectile {
                damage: 1,
                team: Team(0),
                ttl: 1,
                target: StableId::new(0),
                fx,
                fy,
            }),
            ..SavedEntity::default()
        }
    }

    fn spawn(saved: &SavedEntity) -> Result<(), PersistenceError> {
        saved.spawn_into(&mut Ecs::new()).map(|_| ())
    }

    #[test]
    fn out_of_map_positions_are_rejected() {
        for position in [
            Position::new(-1, 0),
            Position::new(0, -1),
            Position::new(MAP_W, 0),
            Position::new(0, MAP_H),
        ] {
            assert!(
                matches!(
                    spawn(&unit(1, position, Order::Idle)),
                    Err(PersistenceError::InvalidState { .. })
                ),
                "position {position:?} must be rejected"
            );
        }
        // A valid tile still restores.
        assert!(spawn(&unit(1, Position::new(MAP_W - 1, MAP_H - 1), Order::Idle)).is_ok());
    }

    #[test]
    fn out_of_map_move_targets_are_rejected() {
        for (x, y) in [(-1, 0), (0, -1), (MAP_W, 0), (0, MAP_H)] {
            for order in [Order::MoveTo { x, y }, Order::AttackMoveTo { x, y }] {
                assert!(
                    matches!(
                        spawn(&unit(1, Position::new(0, 0), order)),
                        Err(PersistenceError::InvalidState { .. })
                    ),
                    "target ({x}, {y}) must be rejected for {order:?}"
                );
            }
        }
        for order in [
            Order::MoveTo {
                x: MAP_W - 1,
                y: MAP_H - 1,
            },
            Order::AttackMoveTo {
                x: MAP_W - 1,
                y: MAP_H - 1,
            },
        ] {
            assert!(spawn(&unit(1, Position::new(0, 0), order)).is_ok());
        }
    }

    #[test]
    fn projectile_coordinates_outside_the_travel_range_are_rejected() {
        let (min_x, max_x) = fx_range();
        for (fx, fy) in [
            (min_x - 1, 0),
            (max_x + 1, 0),
            (0, min_x - 1),
            (0, max_x + 1),
            (i32::MAX, 0),
        ] {
            assert!(
                matches!(
                    spawn(&projectile(2, fx, fy)),
                    Err(PersistenceError::InvalidState { .. })
                ),
                "projectile ({fx}, {fy}) must be rejected"
            );
        }
        assert!(spawn(&projectile(2, min_x, max_x)).is_ok());
    }

    #[test]
    fn overflowing_next_stable_id_is_rejected() {
        assert!(matches!(
            next_stable_id(u64::MAX),
            Err(PersistenceError::InvalidState { .. })
        ));
        assert!(next_stable_id(u64::MAX - 1).is_ok());
        assert!(next_stable_id(0).is_ok());
    }

    #[test]
    fn combat_targets_must_be_enemies() {
        // Targeting itself can never happen.
        let mut attacker = unit(0, Position::new(0, 0), Order::Idle);
        attacker.combat_target = Some(Some(StableId::new(0)));
        assert!(
            matches!(
                references(&[attacker], 2),
                Err(PersistenceError::InvalidState { .. })
            ),
            "a self target must be rejected"
        );

        // Nor can a unit target its own team.
        let mut attacker = unit(0, Position::new(0, 0), Order::Idle);
        attacker.combat_target = Some(Some(StableId::new(1)));
        let ally = unit(1, Position::new(1, 1), Order::Idle);
        assert!(
            matches!(
                references(&[attacker, ally], 2),
                Err(PersistenceError::InvalidState { .. })
            ),
            "an allied target must be rejected"
        );

        // An enemy is the real case.
        let mut attacker = unit(0, Position::new(0, 0), Order::Idle);
        attacker.combat_target = Some(Some(StableId::new(1)));
        let mut enemy = unit(1, Position::new(1, 1), Order::Idle);
        enemy.team = Some(1);
        assert!(references(&[attacker, enemy], 2).is_ok());

        // A target that despawned this tick stays tolerated.
        let mut attacker = unit(0, Position::new(0, 0), Order::Idle);
        attacker.combat_target = Some(Some(StableId::new(1)));
        assert!(references(&[attacker], 2).is_ok());
    }

    #[test]
    fn references_must_have_been_allocated() {
        let mut attacker = unit(0, Position::new(0, 0), Order::Idle);
        attacker.combat_target = Some(Some(StableId::new(1)));
        let entities = [attacker, projectile(1, 0, 0)];
        // Both references are below the counter: the combat target points at a
        // live entity, the projectile at a despawned one (tolerated).
        assert!(references(&entities, 2).is_ok());

        let mut bad_order = unit(0, Position::new(0, 0), Order::Idle);
        bad_order.combat_target = Some(Some(StableId::new(9)));
        assert!(matches!(
            references(&[bad_order], 2),
            Err(PersistenceError::InvalidState { .. })
        ));

        let mut bad_projectile = projectile(1, 0, 0);
        if let Some(value) = bad_projectile.projectile.as_mut() {
            value.target = StableId::new(u64::MAX);
        }
        assert!(matches!(
            references(&[bad_projectile], 2),
            Err(PersistenceError::InvalidState { .. })
        ));
    }
}
