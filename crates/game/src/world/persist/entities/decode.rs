//! Decoding saved entity records back into an ECS world.

use notmacro_engine::prelude::{ByteReader, Ecs, Health, PersistenceError, Position, Velocity};

use super::super::validate;
use super::{
    SavedEntity, C_BUILDING, C_COOLDOWN, C_HEALTH, C_ORDER, C_POSITION, C_PROJECTILE, C_SELECTED,
    C_TEAM, C_UNIT_KIND, C_VELOCITY, ORDER_ATTACK, ORDER_IDLE, ORDER_MOVE,
};
use crate::world::identity::StableIndex;
use crate::world::{Order, Projectile, StableId, Team};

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
                ORDER_ATTACK => Order::Attack {
                    entity: StableId::new(reader.u64()?),
                },
                tag => return Err(PersistenceError::InvalidTag { tag }),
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
) -> Result<(Ecs, StableIndex), PersistenceError> {
    let mut ecs = Ecs::new();
    let mut index = StableIndex::default();
    for entity in entities {
        let handle = entity.spawn_into(&mut ecs)?;
        index.insert(entity.stable, handle);
    }
    Ok((ecs, index))
}
