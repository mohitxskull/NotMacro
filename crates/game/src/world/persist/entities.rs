//! Entity records: component bundles, encoding and rebuilding.

use notmacro_engine::prelude::EntityHandle as Entity;
use notmacro_engine::prelude::{ByteWriter, PersistenceError};
use notmacro_engine::prelude::{Ecs, Health, Position, Velocity};

use super::validate;
use crate::world::{
    AttackCooldown, Building, BuildingKind, CombatTarget, Game, MoveGoal, Order, Projectile,
    Selected, StableId, Team, UnitKind,
};

mod decode;

pub(super) use decode::{decode_entities, rebuild_entities};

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
const C_COMBAT_TARGET: u32 = 1 << 10;
const C_MOVE_GOAL: u32 = 1 << 11;

/// First payload version that carries the formation goal ([`MoveGoal`]).
///
/// A fixed constant, not [`FORMAT_VERSION`](super::FORMAT_VERSION): the gate
/// must keep meaning "version 6 and later" after the current format is bumped
/// again, otherwise a future version 7 would silently stop reading the goal
/// from version 6 saves (and start writing it into older encodings).
const MOVE_GOAL_FORMAT_VERSION: u16 = 6;

/// Unit bundle of payload versions 4 and 5, before the formation goal.
///
/// Still accepted so older saves load; a unit without the goal component
/// restores with [`MoveGoal::default`].
const UNIT_MASK_NO_GOAL: u32 = C_POSITION
    | C_VELOCITY
    | C_HEALTH
    | C_TEAM
    | C_UNIT_KIND
    | C_SELECTED
    | C_ORDER
    | C_COOLDOWN
    | C_COMBAT_TARGET;
/// Every component a unit entity carries in the current payload version.
const UNIT_MASK: u32 = UNIT_MASK_NO_GOAL | C_MOVE_GOAL;
/// Unit bundle written before combat state was split out of the order.
///
/// Still accepted so older saves load: their `Attack` order is decoded into
/// `Idle` plus a combat target (see [`decode_entities`]).
const LEGACY_UNIT_MASK: u32 = UNIT_MASK_NO_GOAL & !C_COMBAT_TARGET;
/// Every component a building entity carries.
const BUILDING_MASK: u32 = C_POSITION | C_HEALTH | C_TEAM | C_BUILDING;
/// Every component a projectile entity carries.
const PROJECTILE_MASK: u32 = C_POSITION | C_VELOCITY | C_PROJECTILE;

// --- Order tags -------------------------------------------------------------

const ORDER_IDLE: u8 = 0;
const ORDER_MOVE: u8 = 1;
/// Retired `Attack` tag, still decoded for legacy saves.
const ORDER_ATTACK: u8 = 2;
const ORDER_ATTACK_MOVE: u8 = 3;
const ORDER_HOLD: u8 = 4;

impl Game {
    /// Serialises every live entity in ascending stable-id order.
    ///
    /// The formation goal is only written at the current payload version:
    /// encoding an older version (used by the legacy-restore tests) must not
    /// smuggle a newer component into an old container.
    pub(super) fn encode_entities(&self, version: u16) -> Result<Vec<u8>, PersistenceError> {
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
            let mut combat_target = None;
            self.ecs
                .query_one_with::<&CombatTarget, _>(entity, |value| combat_target = Some(value.0));
            let mut move_goal = None;
            if version >= MOVE_GOAL_FORMAT_VERSION {
                self.ecs
                    .query_one_with::<&MoveGoal, _>(entity, |value| move_goal = Some(*value));
            }
            let mut cooldown = None;
            self.ecs
                .query_one_with::<&AttackCooldown, _>(entity, |value| cooldown = Some(value.0));
            let mut building = None;
            self.ecs.query_one_with::<&Building, _>(entity, |value| {
                building = Some((value.kind().code(), value.team()))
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
                combat_target,
                move_goal,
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
    pub(super) stable: StableId,
    pub(super) position: Option<Position>,
    pub(super) velocity: Option<Velocity>,
    pub(super) health: Option<Health>,
    pub(super) team: Option<u8>,
    pub(super) unit_kind: Option<u8>,
    pub(super) selected: Option<bool>,
    pub(super) order: Option<Order>,
    /// `Some` when the entity carries the component; the inner option is its
    /// value (a unit may carry `CombatTarget(None)`).
    pub(super) combat_target: Option<Option<StableId>>,
    /// `Some` when the unit carries the formation-goal component.
    pub(super) move_goal: Option<MoveGoal>,
    pub(super) cooldown: Option<u32>,
    pub(super) building: Option<(u8, u8)>,
    pub(super) projectile: Option<Projectile>,
}

/// Rejects a team byte from a save that no live team corresponds to.
fn valid_team(value: u8) -> Result<Team, PersistenceError> {
    Team::try_new(value).map_err(|tag| PersistenceError::InvalidTag { tag })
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
        if self.combat_target.is_some() {
            mask |= C_COMBAT_TARGET;
        }
        if self.move_goal.is_some() {
            mask |= C_MOVE_GOAL;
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
                Order::AttackMoveTo { x, y } => {
                    writer.u8(ORDER_ATTACK_MOVE);
                    writer.i32(x);
                    writer.i32(y);
                }
                Order::Hold => writer.u8(ORDER_HOLD),
            }
        }
        if let Some(target) = self.combat_target {
            match target {
                None => writer.u8(0),
                Some(id) => {
                    writer.u8(1);
                    writer.u64(id.get());
                }
            }
        }
        if let Some(goal) = self.move_goal {
            match goal.slot {
                None => writer.u8(0),
                Some(slot) => {
                    writer.u8(1);
                    writer.i32(slot.x);
                    writer.i32(slot.y);
                }
            }
            writer.u16(goal.blocked);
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

    /// Spawns this entity's component bundle at the current payload version.
    ///
    /// Only test builders have no payload version to thread; the restore path
    /// calls [`Self::spawn_into_at`] with the save's own version.
    #[cfg(test)]
    pub(super) fn spawn_into(&self, ecs: &mut Ecs) -> Result<Entity, PersistenceError> {
        self.spawn_into_at(ecs, super::FORMAT_VERSION)
    }

    /// Spawns this entity's component bundle, returning the new handle.
    ///
    /// Coordinates are validated first: a structurally complete save can still
    /// carry a position or target the simulation can never produce, and those
    /// would index map-sized arrays out of bounds on the next tick.
    ///
    /// `version` is the payload version the record was read from, so an
    /// unsupported component mask names that version rather than the current
    /// one (a legacy save reports its own version in the error).
    pub(super) fn spawn_into_at(
        &self,
        ecs: &mut Ecs,
        version: u16,
    ) -> Result<Entity, PersistenceError> {
        let mask = self.mask();
        let position = self.position.ok_or(PersistenceError::Truncated)?;
        match mask {
            UNIT_MASK | UNIT_MASK_NO_GOAL | LEGACY_UNIT_MASK => {
                let position = validate::tile_position(position)?;
                let velocity = self.velocity.ok_or(PersistenceError::Truncated)?;
                let health = self.health.ok_or(PersistenceError::Truncated)?;
                let team = valid_team(self.team.ok_or(PersistenceError::Truncated)?)?;
                let kind = match self.unit_kind.ok_or(PersistenceError::Truncated)? {
                    0 => UnitKind::Infantry,
                    1 => UnitKind::Tank,
                    tag => return Err(PersistenceError::InvalidTag { tag }),
                };
                let selected = self.selected.ok_or(PersistenceError::Truncated)?;
                let order = self.order.ok_or(PersistenceError::Truncated)?;
                if let Some((x, y)) = order.travel_target() {
                    validate::move_target(x, y)?;
                }
                let target = self.combat_target.unwrap_or(None);
                // Absent in payload versions 3-5: those units restore with no
                // formation slot (the old single-destination behaviour).
                let move_goal = self.move_goal.unwrap_or_default();
                if let Some(slot) = move_goal.slot {
                    validate::move_target(slot.x, slot.y)?;
                }
                let cooldown = self.cooldown.ok_or(PersistenceError::Truncated)?;
                Ok(ecs.spawn((
                    position,
                    velocity,
                    health,
                    team,
                    kind,
                    Selected(selected),
                    order,
                    CombatTarget(target),
                    move_goal,
                    AttackCooldown(cooldown),
                    self.stable,
                )))
            }
            BUILDING_MASK => {
                let position = validate::tile_position(position)?;
                let health = self.health.ok_or(PersistenceError::Truncated)?;
                let team = valid_team(self.team.ok_or(PersistenceError::Truncated)?)?;
                let (kind, building_team) = self.building.ok_or(PersistenceError::Truncated)?;
                let kind = match kind {
                    0 => BuildingKind::Hq,
                    1 => BuildingKind::Barracks,
                    tag => return Err(PersistenceError::InvalidTag { tag }),
                };
                let building_team = valid_team(building_team)?;
                Ok(ecs.spawn((
                    position,
                    health,
                    team,
                    Building::new(kind, building_team.0),
                    self.stable,
                )))
            }
            PROJECTILE_MASK => {
                let velocity = self.velocity.ok_or(PersistenceError::Truncated)?;
                let projectile = self.projectile.ok_or(PersistenceError::Truncated)?;
                valid_team(projectile.team.0)?;
                validate::projectile(projectile, position)?;
                Ok(ecs.spawn((position, velocity, projectile, self.stable)))
            }
            _ => Err(PersistenceError::UnsupportedSchema { id: mask, version }),
        }
    }
}

#[cfg(test)]
mod tests;
