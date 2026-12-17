//! Decoding saved entity records back into an ECS world.

use notmacro_engine::prelude::{ByteReader, Ecs, Health, PersistenceError, Position, Velocity};

use super::super::validate;
use super::{
    SavedEntity, C_BUILDING, C_COMBAT_TARGET, C_COOLDOWN, C_HEALTH, C_MOVE_GOAL, C_ORDER,
    C_POSITION, C_PROJECTILE, C_SELECTED, C_TEAM, C_UNIT_KIND, C_VELOCITY, ORDER_ATTACK,
    ORDER_ATTACK_MOVE, ORDER_HOLD, ORDER_IDLE, ORDER_MOVE,
};
use crate::world::identity::StableIndex;
use crate::world::{MoveGoal, Order, Projectile, StableId, Team};

pub(crate) fn decode_entities(bytes: &[u8]) -> Result<(Vec<SavedEntity>, u64), PersistenceError> {
    let mut reader = ByteReader::new(bytes);
    let next_stable_id = reader.u64()?;
    validate::next_stable_id(next_stable_id)?;
    let count = reader.u32()? as usize;
    // At least a stable id and a mask per entity.
    if count > reader.remaining() / 12 {
        return Err(PersistenceError::Truncated);
    }
    let mut entities = Vec::with_capacity(count);
    for _ in 0..count {
        let stable = StableId::new(reader.u64()?);
        let mask = reader.u32()?;
        let mut entity = SavedEntity {
            stable,
            ..SavedEntity::default()
        };
        if mask & C_POSITION != 0 {
            entity.position = Some(Position::new(reader.i32()?, reader.i32()?));
        }
        if mask & C_VELOCITY != 0 {
            entity.velocity = Some(Velocity {
                dx: reader.i32()?,
                dy: reader.i32()?,
            });
        }
        if mask & C_HEALTH != 0 {
            entity.health = Some(Health {
                current: reader.i32()?,
                max: reader.i32()?,
            });
        }
        if mask & C_TEAM != 0 {
            entity.team = Some(reader.u8()?);
        }
        if mask & C_UNIT_KIND != 0 {
            entity.unit_kind = Some(reader.u8()?);
        }
        if mask & C_SELECTED != 0 {
            entity.selected = Some(reader.u8()? != 0);
        }
        if mask & C_ORDER != 0 {
            entity.order = Some(match reader.u8()? {
                ORDER_IDLE => Order::Idle,
                ORDER_MOVE => Order::MoveTo {
                    x: reader.i32()?,
                    y: reader.i32()?,
                },
                // Legacy tag: the target used to live inside the order. Split
                // it into durable intent (`Idle`) plus combat state.
                ORDER_ATTACK => {
                    entity.combat_target = Some(Some(StableId::new(reader.u64()?)));
                    Order::Idle
                }
                ORDER_ATTACK_MOVE => Order::AttackMoveTo {
                    x: reader.i32()?,
                    y: reader.i32()?,
                },
                ORDER_HOLD => Order::Hold,
                tag => return Err(PersistenceError::InvalidTag { tag }),
            });
        }
        if mask & C_COMBAT_TARGET != 0 {
            entity.combat_target = Some(match reader.u8()? {
                0 => None,
                1 => Some(StableId::new(reader.u64()?)),
                tag => return Err(PersistenceError::InvalidTag { tag }),
            });
        }
        if mask & C_MOVE_GOAL != 0 {
            let slot = match reader.u8()? {
                0 => None,
                1 => Some(Position::new(reader.i32()?, reader.i32()?)),
                tag => return Err(PersistenceError::InvalidTag { tag }),
            };
            entity.move_goal = Some(MoveGoal {
                slot,
                blocked: reader.u16()?,
            });
        }
        if mask & C_COOLDOWN != 0 {
            entity.cooldown = Some(reader.u32()?);
        }
        if mask & C_BUILDING != 0 {
            entity.building = Some((reader.u8()?, reader.u8()?));
        }
        if mask & C_PROJECTILE != 0 {
            entity.projectile = Some(Projectile {
                damage: reader.i32()?,
                team: Team(reader.u8()?),
                ttl: reader.u32()?,
                target: StableId::new(reader.u64()?),
                fx: reader.i32()?,
                fy: reader.i32()?,
            });
        }
        entities.push(entity);
    }
    reader.finish()?;

    // Canonical order: ascending stable id. Ids are unique and already handed
    // out, so every record must be below the saved counter.
    entities.sort_unstable_by_key(|entity| entity.stable);
    if entities
        .windows(2)
        .any(|pair| pair[0].stable == pair[1].stable)
        || entities
            .last()
            .is_some_and(|entity| entity.stable.get() >= next_stable_id)
    {
        return Err(PersistenceError::Truncated);
    }
    validate::references(&entities, next_stable_id)?;
    Ok((entities, next_stable_id))
}

/// Spawns every saved entity into a fresh ECS in ascending stable-id order and
/// builds the `StableId -> Entity` resolution index.
///
/// `hecs` assigns whatever handles it likes; no persistent state refers to
/// them, so the restored world only needs the index to resolve references.
pub(crate) fn rebuild_entities(
    entities: &[SavedEntity],
    version: u16,
) -> Result<(Ecs, StableIndex), PersistenceError> {
    let mut ecs = Ecs::new();
    let mut index = StableIndex::default();
    for entity in entities {
        let handle = entity.spawn_into_at(&mut ecs, version)?;
        index.insert(entity.stable, handle);
    }
    Ok((ecs, index))
}

#[cfg(test)]
mod tests {
    use notmacro_engine::prelude::ByteWriter;

    use super::super::{
        SavedEntity, LEGACY_UNIT_MASK, ORDER_ATTACK, ORDER_ATTACK_MOVE, ORDER_HOLD, UNIT_MASK,
        UNIT_MASK_NO_GOAL,
    };
    use super::*;

    /// One unit record with every component up to `selected`, then `tail`.
    fn one_entity(mask: u32, tail: impl FnOnce(&mut ByteWriter<'_>)) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut writer = ByteWriter::new(&mut out);
            writer.u64(10); // next stable id
            writer.u32(1); // entity count
            writer.u64(0); // stable id
            writer.u32(mask);
            writer.i32(1);
            writer.i32(2); // position
            writer.i32(0);
            writer.i32(0); // velocity
            writer.i32(10);
            writer.i32(10); // health
            writer.u8(0); // team
            writer.u8(0); // unit kind
            writer.u8(0); // selected
            tail(&mut writer);
        }
        out
    }

    #[test]
    fn legacy_attack_order_decodes_to_idle_plus_target() {
        let bytes = one_entity(LEGACY_UNIT_MASK, |writer| {
            writer.u8(ORDER_ATTACK);
            writer.u64(9);
            writer.u32(0); // cooldown
        });
        let (entities, next) = decode_entities(&bytes).expect("legacy save decodes");
        assert_eq!(next, 10);
        assert_eq!(entities[0].order, Some(Order::Idle));
        assert_eq!(entities[0].combat_target, Some(Some(StableId::new(9))));
    }

    #[test]
    fn new_order_tags_and_combat_target_component_decode() {
        let attack_move = one_entity(LEGACY_UNIT_MASK, |writer| {
            writer.u8(ORDER_ATTACK_MOVE);
            writer.i32(3);
            writer.i32(4);
            writer.u32(0);
        });
        let (entities, _) = decode_entities(&attack_move).expect("attack-move decodes");
        assert_eq!(entities[0].order, Some(Order::AttackMoveTo { x: 3, y: 4 }));

        let hold = one_entity(UNIT_MASK_NO_GOAL, |writer| {
            writer.u8(ORDER_HOLD);
            writer.u8(1);
            writer.u64(9);
            writer.u32(0);
        });
        let (entities, _) = decode_entities(&hold).expect("hold decodes");
        assert_eq!(entities[0].order, Some(Order::Hold));
        assert_eq!(entities[0].combat_target, Some(Some(StableId::new(9))));
        assert_eq!(entities[0].move_goal, None, "pre-goal saves have no slot");
    }

    #[test]
    fn the_formation_goal_component_round_trips() {
        let bytes = one_entity(UNIT_MASK, |writer| {
            writer.u8(ORDER_MOVE);
            writer.i32(7);
            writer.i32(8);
            writer.u8(0);
            writer.u8(1);
            writer.i32(9);
            writer.i32(10);
            writer.u16(3);
            writer.u32(0);
        });
        let (entities, _) = decode_entities(&bytes).expect("goal decodes");
        assert_eq!(entities[0].order, Some(Order::MoveTo { x: 7, y: 8 }));
        assert_eq!(
            entities[0].move_goal,
            Some(MoveGoal {
                slot: Some(Position::new(9, 10)),
                blocked: 3,
            })
        );
    }

    #[test]
    fn unsupported_schema_reports_the_payload_version() {
        let entity = SavedEntity {
            stable: StableId::new(0),
            position: Some(Position::new(1, 2)),
            ..SavedEntity::default()
        };
        let mut ecs = Ecs::new();
        let error = entity
            .spawn_into_at(&mut ecs, 4)
            .expect_err("a position-only mask is not a known bundle");
        assert!(
            matches!(
                error,
                PersistenceError::UnsupportedSchema { version: 4, .. }
            ),
            "a legacy payload must name its own version, got {error:?}"
        );
    }

    #[test]
    fn an_unknown_combat_target_tag_is_rejected() {
        let bytes = one_entity(UNIT_MASK, |writer| {
            writer.u8(ORDER_HOLD);
            writer.u8(2);
            writer.u32(0);
        });
        assert!(matches!(
            decode_entities(&bytes),
            Err(PersistenceError::InvalidTag { tag: 2 })
        ));
    }
}
