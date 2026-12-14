//! Entity records: component bundles, encoding and rebuilding.

use std::collections::BTreeMap;

use notmacro_engine::ecs::EntityHandle as Entity;
use notmacro_engine::ecs::{Ecs, Health, Position, Velocity};
use notmacro_engine::persistence::{ByteReader, ByteWriter, PersistenceError};

use super::FORMAT_VERSION;
use crate::world::{
    AttackCooldown, Building, BuildingKind, Game, Order, Projectile, Selected, StableId, Team,
    UnitKind,
};

// --- Component presence mask ------------------------------------------------

const C_POSITION: u32 = 1 << 0;
const C_VELOCITY: u32 = 1 << 1;
const C_HEALTH: u32 = 1 << 2;
const C_TEAM: u32 = 1 << 3;
const C_UNIT_KIND: u32 = 1 << 4;
const C_SELECTED: u32 = 1 << 5;
const C_ORDER: u32 = 1 << 6;
const C_COOLDOWN: u32 = 1 << 7;
const C_BUILDING: u32 = 1 << 8;
const C_PROJECTILE: u32 = 1 << 9;

/// Every component a unit entity carries.
const UNIT_MASK: u32 =
    C_POSITION | C_VELOCITY | C_HEALTH | C_TEAM | C_UNIT_KIND | C_SELECTED | C_ORDER | C_COOLDOWN;
/// Every component a building entity carries.
const BUILDING_MASK: u32 = C_POSITION | C_HEALTH | C_TEAM | C_BUILDING;
/// Every component a projectile entity carries.
const PROJECTILE_MASK: u32 = C_POSITION | C_VELOCITY | C_PROJECTILE;

// --- Order tags -------------------------------------------------------------

const ORDER_IDLE: u8 = 0;
const ORDER_MOVE: u8 = 1;
const ORDER_ATTACK: u8 = 2;

impl Game {
    /// Serialises every live entity in ascending stable-id order.
    pub(super) fn encode_entities(&self) -> Result<Vec<u8>, PersistenceError> {
        let mut out = Vec::new();
        let mut writer = ByteWriter::new(&mut out);
        writer.u64(self.identity.next_id);
        let mut ids: Vec<(StableId, Entity)> = self
            .ecs
            .query::<(Entity, &StableId)>()
            .iter()
            .map(|(entity, stable)| (*stable, entity))
            .collect();
        ids.sort_by_key(|(stable, _)| *stable);
        writer.len_u32(ids.len())?;
        for (stable, entity) in ids {
            writer.u64(stable.get());

            let mut position = None;
            self.ecs
                .query_one_with::<&Position, _>(entity, |value| position = Some(*value));
            let mut velocity = None;
            self.ecs
                .query_one_with::<&Velocity, _>(entity, |value| velocity = Some(*value));
            let mut health = None;
            self.ecs
                .query_one_with::<&Health, _>(entity, |value| health = Some(*value));
            let mut team = None;
            self.ecs
                .query_one_with::<&Team, _>(entity, |value| team = Some(value.0));
            let mut unit_kind = None;
            self.ecs.query_one_with::<&UnitKind, _>(entity, |value| {
                unit_kind = Some(match *value {
                    UnitKind::Infantry => 0,
                    UnitKind::Tank => 1,
                })
            });
            let mut selected = None;
            self.ecs
                .query_one_with::<&Selected, _>(entity, |value| selected = Some(value.0));
            let mut order = None;
            self.ecs
                .query_one_with::<&Order, _>(entity, |value| order = Some(*value));
            let mut cooldown = None;
            self.ecs
                .query_one_with::<&AttackCooldown, _>(entity, |value| cooldown = Some(value.0));
            let mut building = None;
            self.ecs.query_one_with::<&Building, _>(entity, |value| {
                building = Some((value.kind.code(), value.team))
            });
            let mut projectile = None;
            self.ecs
                .query_one_with::<&Projectile, _>(entity, |value| projectile = Some(*value));

            let saved = SavedEntity {
                stable,
                position,
                velocity,
                health,
                team,
                unit_kind,
                selected,
                order,
                cooldown,
                building,
                projectile,
            };
            saved.encode(&mut writer);
        }
        Ok(out)
    }
}

/// One live entity's stable identity plus whichever components it carries.
#[derive(Default)]
pub(super) struct SavedEntity {
    stable: StableId,
    position: Option<Position>,
    velocity: Option<Velocity>,
    health: Option<Health>,
    team: Option<u8>,
    unit_kind: Option<u8>,
    selected: Option<bool>,
    order: Option<Order>,
    cooldown: Option<u32>,
    building: Option<(u8, u8)>,
    projectile: Option<Projectile>,
}

impl SavedEntity {
    fn mask(&self) -> u32 {
        let mut mask = 0;
        if self.position.is_some() {
            mask |= C_POSITION;
        }
        if self.velocity.is_some() {
            mask |= C_VELOCITY;
        }
        if self.health.is_some() {
            mask |= C_HEALTH;
        }
        if self.team.is_some() {
            mask |= C_TEAM;
        }
        if self.unit_kind.is_some() {
            mask |= C_UNIT_KIND;
        }
        if self.selected.is_some() {
            mask |= C_SELECTED;
        }
        if self.order.is_some() {
            mask |= C_ORDER;
        }
        if self.cooldown.is_some() {
            mask |= C_COOLDOWN;
        }
        if self.building.is_some() {
            mask |= C_BUILDING;
        }
        if self.projectile.is_some() {
            mask |= C_PROJECTILE;
        }
        mask
    }

    fn encode(&self, writer: &mut ByteWriter<'_>) {
        writer.u32(self.mask());
        if let Some(position) = self.position {
            writer.i32(position.x);
            writer.i32(position.y);
        }
        if let Some(velocity) = self.velocity {
            writer.i32(velocity.dx);
            writer.i32(velocity.dy);
        }
        if let Some(health) = self.health {
            writer.i32(health.current);
            writer.i32(health.max);
        }
        if let Some(team) = self.team {
            writer.u8(team);
        }
        if let Some(kind) = self.unit_kind {
            writer.u8(kind);
        }
        if let Some(selected) = self.selected {
            writer.u8(u8::from(selected));
        }
        if let Some(order) = self.order {
            match order {
                Order::Idle => writer.u8(ORDER_IDLE),
                Order::MoveTo { x, y } => {
                    writer.u8(ORDER_MOVE);
                    writer.i32(x);
                    writer.i32(y);
                }
                Order::Attack { entity } => {
                    writer.u8(ORDER_ATTACK);
                    writer.u64(entity.get());
                }
            }
        }
        if let Some(cooldown) = self.cooldown {
            writer.u32(cooldown);
        }
        if let Some((kind, team)) = self.building {
            writer.u8(kind);
            writer.u8(team);
        }
        if let Some(projectile) = self.projectile {
            writer.i32(projectile.damage);
            writer.u8(projectile.team.0);
            writer.u32(projectile.ttl);
            writer.u64(projectile.target.get());
            writer.i32(projectile.fx);
            writer.i32(projectile.fy);
        }
    }

    /// Spawns this entity's component bundle, returning the new handle.
    fn spawn_into(&self, ecs: &mut Ecs) -> Result<Entity, PersistenceError> {
        let mask = self.mask();
        let position = self.position.ok_or(PersistenceError::Truncated)?;
        match mask {
            UNIT_MASK => {
                let velocity = self.velocity.ok_or(PersistenceError::Truncated)?;
                let health = self.health.ok_or(PersistenceError::Truncated)?;
                let team = self.team.ok_or(PersistenceError::Truncated)?;
                let kind = match self.unit_kind.ok_or(PersistenceError::Truncated)? {
                    0 => UnitKind::Infantry,
                    1 => UnitKind::Tank,
                    tag => return Err(PersistenceError::InvalidTag { tag }),
                };
                let selected = self.selected.ok_or(PersistenceError::Truncated)?;
                let order = self.order.ok_or(PersistenceError::Truncated)?;
                let cooldown = self.cooldown.ok_or(PersistenceError::Truncated)?;
                Ok(ecs.spawn((
                    position,
                    velocity,
                    health,
                    Team(team),
                    kind,
                    Selected(selected),
                    order,
                    AttackCooldown(cooldown),
                    self.stable,
                )))
            }
            BUILDING_MASK => {
                let health = self.health.ok_or(PersistenceError::Truncated)?;
                let team = self.team.ok_or(PersistenceError::Truncated)?;
                let (kind, building_team) = self.building.ok_or(PersistenceError::Truncated)?;
                let kind = match kind {
                    0 => BuildingKind::Hq,
                    1 => BuildingKind::Barracks,
                    tag => return Err(PersistenceError::InvalidTag { tag }),
                };
                Ok(ecs.spawn((
                    position,
                    health,
                    Team(team),
                    Building {
                        kind,
                        team: building_team,
                    },
                    self.stable,
                )))
            }
            PROJECTILE_MASK => {
                let velocity = self.velocity.ok_or(PersistenceError::Truncated)?;
                let projectile = self.projectile.ok_or(PersistenceError::Truncated)?;
                Ok(ecs.spawn((position, velocity, projectile, self.stable)))
            }
            _ => Err(PersistenceError::UnsupportedSchema {
                id: mask,
                version: FORMAT_VERSION,
            }),
        }
    }
}

pub(super) fn decode_entities(bytes: &[u8]) -> Result<(Vec<SavedEntity>, u64), PersistenceError> {
    let mut reader = ByteReader::new(bytes);
    let next_stable_id = reader.u64()?;
    let count = reader.u32()? as usize;
    // At least a stable id and a mask per entity.
    if count > reader.remaining() / 12 {
        return Err(PersistenceError::Truncated);
    }
    let mut entities = Vec::with_capacity(count);
    for _ in 0..count {
        let stable = StableId(reader.u64()?);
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
                    entity: StableId(reader.u64()?),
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
                target: StableId(reader.u64()?),
                fx: reader.i32()?,
                fy: reader.i32()?,
            });
        }
        entities.push(entity);
    }
    reader.finish()?;

    // Canonical order: ascending stable id. Ids are unique and already handed
    // out, so every record must be below the saved counter.
    entities.sort_by_key(|entity| entity.stable);
    if entities
        .windows(2)
        .any(|pair| pair[0].stable == pair[1].stable)
        || entities
            .last()
            .is_some_and(|entity| entity.stable.get() >= next_stable_id)
    {
        return Err(PersistenceError::Truncated);
    }
    Ok((entities, next_stable_id))
}

/// Spawns every saved entity into a fresh ECS in ascending stable-id order and
/// builds the `StableId -> Entity` resolution index.
///
/// `hecs` assigns whatever handles it likes; no persistent state refers to
/// them, so the restored world only needs the index to resolve references.
pub(super) fn rebuild_entities(
    entities: &[SavedEntity],
) -> Result<(Ecs, BTreeMap<StableId, Entity>), PersistenceError> {
    let mut ecs = Ecs::new();
    let mut index = BTreeMap::new();
    for entity in entities {
        let handle = entity.spawn_into(&mut ecs)?;
        index.insert(entity.stable, handle);
    }
    Ok((ecs, index))
}
