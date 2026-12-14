//! [`Snapshot`] for the RTS game: a real state snapshot, not a replay.
//!
//! ## Approach: sectioned state snapshot
//!
//! The payload is a [`SectionedSave`] (magic `NMS2`, `Schema::CURRENT` =
//! `{ id: 1, version: 1 }`) carrying one length-prefixed section per concern.
//! Restoring rebuilds the world directly from those sections: there is no
//! re-simulation, so restore cost does not depend on the saved tick.
//!
//! ## Section keys
//!
//! | key    | name        | contents                                             |
//! |--------|-------------|------------------------------------------------------|
//! | `0x00` | `FORMAT`    | `NMG1` magic + `u16` payload version                  |
//! | `0x01` | `SIM`       | [`Simulation::snapshot`] (tick, seed, RNG, accumulator) |
//! | `0x02` | `TILES`     | tilemap bytes                                        |
//! | `0x03` | `ENTITIES`  | `next_stable_id` + every entity: stable id + bundle  |
//! | `0x04` | `RESOURCES` | per-team mineral stockpiles                          |
//! | `0x05` | `QUEUES`    | per-team production queues                           |
//! | `0x06` | `OUTCOME`   | match outcome                                        |
//! | `0x07` | `AI`        | AI team + behaviour-stack state                      |
//! | `0x08` | `FOG`       | sticky `explored` bitmap                             |
//! | `0x09` | `COMMANDS`  | applied command log + pending commands               |
//!
//! ## Rebuilt after restore (derived, never stored)
//!
//! * `visible` fog and the fog refcounts: rebuilt from the restored ECS with
//!   [`Game::rebuild_fog`] (`explored` is history, so it *is* stored).
//! * the multi-level component graph: rebuilt from the tilemap.
//! * cached flow fields: dropped; they are recomputed on demand.
//! * scratch buffers, event queues and the render cache: reset.
//!
//! ## Entity identity
//!
//! Each entity carries a game-owned [`StableId`], assigned monotonically at
//! spawn. Cross-entity references (`Order::Attack`, `Projectile::target`) store
//! that stable id, never a `hecs` handle. The `ENTITIES` section is therefore a
//! list of `(StableId, component bundle)` records plus the `next_stable_id`
//! counter, and restore simply spawns the records in ascending `StableId` order
//! into a fresh world and builds the `StableId -> Entity` index. `hecs` is free
//! to hand out any ids or generations: no persistent state depends on them.
//!
//! This replaces the old approach of storing `Entity::to_bits()` and driving
//! the `hecs` allocator (despawn/respawn LIFO) until the generation bits
//! matched, which depended on allocator internals.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};

use notmacro_engine::ecs::EntityHandle as Entity;
use notmacro_engine::ecs::{Ecs, Health, Position, Velocity};
use notmacro_engine::persistence::{PersistenceError, SectionedSave, Snapshot};
use notmacro_engine::sim::Simulation;

use super::map::{MAP_H, MAP_W};
use super::scratch::Scratch;
use super::view::ViewCache;
use super::{
    AiManager, AttackCooldown, Building, BuildingKind, CommandInbox, Game, GameOutcome, Order,
    PlayerCommand, ProductionOrder, Projectile, Resources, Selected, StableId, Team, UnitKind,
    AI_TEAM, TEAM_COUNT,
};

// --- Section keys -----------------------------------------------------------

const KEY_FORMAT: u32 = 0x00;
const KEY_SIM: u32 = 0x01;
const KEY_TILES: u32 = 0x02;
const KEY_ENTITIES: u32 = 0x03;
const KEY_RESOURCES: u32 = 0x04;
const KEY_QUEUES: u32 = 0x05;
const KEY_OUTCOME: u32 = 0x06;
const KEY_AI: u32 = 0x07;
const KEY_FOG: u32 = 0x08;
const KEY_COMMANDS: u32 = 0x09;

/// Magic at the start of the `FORMAT` section.
const FORMAT_MAGIC: [u8; 4] = *b"NMG1";
/// Version of the section payloads below. Bumped when their meaning changes.
///
/// Version 2 stores the pending inbox exactly: input delay, next sequence and
/// each pending command's `(tick, sequence)` key, so a restore reproduces the
/// inbox (and therefore the state checksum) bit for bit.
///
/// Version 3 stores game-owned stable identity in `ENTITIES` (`next_stable_id`
/// plus one `StableId` per record) instead of `hecs` handle bits. Older saves
/// are rejected with [`PersistenceError::UnsupportedVersion`].
const FORMAT_VERSION: u16 = 3;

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

impl Snapshot for Game {
    fn snapshot(&self, out: &mut Vec<u8>) {
        let mut save = SectionedSave::new(self.sim.seed, self.sim.tick);

        let mut format = Vec::new();
        format.extend_from_slice(&FORMAT_MAGIC);
        format.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        save.insert(KEY_FORMAT, format);

        let mut sim = Vec::new();
        self.sim.snapshot(&mut sim);
        save.insert(KEY_SIM, sim);

        let mut tiles = Vec::new();
        put_u32(&mut tiles, u32_len(self.world.tiles.len()));
        tiles.extend_from_slice(&self.world.tiles);
        save.insert(KEY_TILES, tiles);

        save.insert(KEY_ENTITIES, self.encode_entities());
        save.insert(KEY_RESOURCES, self.encode_resources());
        save.insert(KEY_QUEUES, self.encode_queues());

        let mut outcome = Vec::new();
        put_u8(&mut outcome, self.outcome.code());
        save.insert(KEY_OUTCOME, outcome);

        let mut ai = Vec::new();
        self.ai.snapshot_state(&mut ai);
        save.insert(KEY_AI, ai);

        let mut fog = Vec::new();
        put_u32(&mut fog, u32_len(self.world.explored.len()));
        for explored in &self.world.explored {
            put_u8(&mut fog, u8::from(*explored));
        }
        save.insert(KEY_FOG, fog);

        let mut commands = Vec::new();
        put_u32(&mut commands, u32_len(self.input.log.len()));
        for (tick, command) in &self.input.log {
            put_u64(&mut commands, *tick);
            put_bytes(&mut commands, &command.to_bytes());
        }
        put_u64(&mut commands, self.input.inbox.delay());
        put_u64(&mut commands, self.input.inbox.next_sequence());
        put_u32(&mut commands, u32_len(self.input.inbox.len()));
        for (tick, sequence, command) in self.input.inbox.scheduled_entries() {
            put_u64(&mut commands, tick);
            put_u64(&mut commands, sequence);
            put_bytes(&mut commands, &command.to_bytes());
        }
        save.insert(KEY_COMMANDS, commands);

        out.extend_from_slice(&save.to_bytes());
    }

    fn restore(&mut self, bytes: &[u8]) -> Result<(), PersistenceError> {
        let save = SectionedSave::from_bytes(bytes)?;

        // --- FORMAT ---------------------------------------------------------
        let mut format = Reader::new(required(&save, KEY_FORMAT)?);
        format.magic(FORMAT_MAGIC)?;
        let version = format.u16()?;
        if version != FORMAT_VERSION {
            return Err(PersistenceError::UnsupportedVersion(version));
        }
        format.finish()?;

        // --- SIM ------------------------------------------------------------
        let mut sim = Simulation::new(save.seed);
        sim.restore(required(&save, KEY_SIM)?)?;

        // --- TILES ----------------------------------------------------------
        let mut tiles_reader = Reader::new(required(&save, KEY_TILES)?);
        let tile_len = tiles_reader.u32()? as usize;
        let tiles = tiles_reader.take(tile_len)?.to_vec();
        tiles_reader.finish()?;
        if tiles.len() != (MAP_W * MAP_H) as usize {
            return Err(PersistenceError::Truncated);
        }

        // --- ENTITIES -------------------------------------------------------
        let (entities, next_stable_id) = decode_entities(required(&save, KEY_ENTITIES)?)?;
        let (ecs, stable_index) = rebuild_entities(&entities)?;

        // --- RESOURCES / QUEUES / OUTCOME -----------------------------------
        let resources = decode_resources(required(&save, KEY_RESOURCES)?)?;
        let queues = decode_queues(required(&save, KEY_QUEUES)?)?;
        let mut outcome_reader = Reader::new(required(&save, KEY_OUTCOME)?);
        let outcome = match outcome_reader.u8()? {
            0 => GameOutcome::Ongoing,
            1 => GameOutcome::PlayerWon,
            2 => GameOutcome::PlayerLost,
            _ => return Err(PersistenceError::Truncated),
        };
        outcome_reader.finish()?;

        // --- AI -------------------------------------------------------------
        let mut ai = AiManager::new(AI_TEAM);
        ai.restore_state(required(&save, KEY_AI)?)?;

        // --- FOG ------------------------------------------------------------
        let mut fog_reader = Reader::new(required(&save, KEY_FOG)?);
        let fog_len = fog_reader.u32()? as usize;
        if fog_len != (MAP_W * MAP_H) as usize {
            return Err(PersistenceError::Truncated);
        }
        let mut explored = Vec::with_capacity(fog_len);
        for _ in 0..fog_len {
            explored.push(fog_reader.u8()? != 0);
        }
        fog_reader.finish()?;

        // --- COMMANDS -------------------------------------------------------
        let mut commands = Reader::new(required(&save, KEY_COMMANDS)?);
        let log_count = commands.u32()? as usize;
        if log_count > commands.remaining() / 12 {
            return Err(PersistenceError::Truncated);
        }
        let mut command_log = Vec::with_capacity(log_count);
        for _ in 0..log_count {
            let tick = commands.u64()?;
            let command = PlayerCommand::from_bytes(commands.bytes()?)?;
            command_log.push((tick, command));
        }
        let delay = commands.u64()?;
        let next_sequence = commands.u64()?;
        let pending_count = commands.u32()? as usize;
        // Tick + sequence + length prefix per command.
        if pending_count > commands.remaining() / 20 {
            return Err(PersistenceError::Truncated);
        }
        let mut pending = Vec::with_capacity(pending_count);
        for _ in 0..pending_count {
            let tick = commands.u64()?;
            let sequence = commands.u64()?;
            let command = PlayerCommand::from_bytes(commands.bytes()?)?;
            pending.push((tick, sequence, command));
        }
        commands.finish()?;

        // Everything parsed cleanly: commit the new state.
        self.sim = sim;
        self.ecs = ecs;
        self.identity.index = stable_index;
        self.identity.next_id = next_stable_id;
        self.world.tiles = tiles;
        self.world.explored = explored;
        self.world.visible = vec![false; self.world.explored.len()];
        self.path.flows.clear();
        self.path.order.clear();
        self.events.clear();
        self.build_events.clear();
        self.economy.resources = resources;
        self.economy.queues = queues;
        self.outcome = outcome;
        // Restore the inbox exactly: same delay, same `(tick, sequence)` keys
        // and the same next sequence counter. Re-scheduling at the current tick
        // would silently retime commands and change the checksum.
        let mut inbox = CommandInbox::new(delay);
        for (tick, sequence, command) in pending {
            inbox.schedule_with_sequence(tick, sequence, command);
        }
        inbox.set_next_sequence(next_sequence);
        self.input.inbox = inbox;
        self.input.log = command_log;
        self.ai = ai;
        self.scratch = Scratch::new();
        self.view_cache = RefCell::new(ViewCache::default());

        // Rebuild the derived state from the restored authoritative state.
        self.rebuild_path_graph();
        self.rebuild_fog();
        Ok(())
    }
}

impl Game {
    /// Restores a snapshot payload into a fresh [`Game::empty`] world.
    ///
    /// This is the cheap load path: no procedural map, armies, path graph or
    /// fog pass is built first only to be overwritten by the restore.
    pub fn from_snapshot(seed: u64, bytes: &[u8]) -> Result<Self, PersistenceError> {
        let mut game = Self::empty(seed);
        game.restore(bytes)?;
        Ok(game)
    }

    /// Serialises every live entity in ascending stable-id order.
    fn encode_entities(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_u64(&mut out, self.identity.next_id);
        let mut ids: Vec<(StableId, Entity)> = self
            .ecs
            .query::<(Entity, &StableId)>()
            .iter()
            .map(|(entity, stable)| (*stable, entity))
            .collect();
        ids.sort_by_key(|(stable, _)| *stable);
        put_u32(&mut out, u32_len(ids.len()));
        for (stable, entity) in ids {
            put_u64(&mut out, stable.get());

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
            saved.encode(&mut out);
        }
        out
    }

    fn encode_resources(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_u32(&mut out, TEAM_COUNT as u32);
        for pool in &self.economy.resources {
            put_i32(&mut out, pool.minerals);
        }
        out
    }

    fn encode_queues(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_u32(&mut out, TEAM_COUNT as u32);
        for queue in &self.economy.queues {
            put_u32(&mut out, u32_len(queue.len()));
            for order in queue {
                put_u8(
                    &mut out,
                    match order.kind {
                        UnitKind::Infantry => 0,
                        UnitKind::Tank => 1,
                    },
                );
                put_u32(&mut out, order.remaining);
            }
        }
        out
    }
}

// --- Entity records ---------------------------------------------------------

/// One live entity's stable identity plus whichever components it carries.
#[derive(Default)]
struct SavedEntity {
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

    fn encode(&self, out: &mut Vec<u8>) {
        put_u32(out, self.mask());
        if let Some(position) = self.position {
            put_i32(out, position.x);
            put_i32(out, position.y);
        }
        if let Some(velocity) = self.velocity {
            put_i32(out, velocity.dx);
            put_i32(out, velocity.dy);
        }
        if let Some(health) = self.health {
            put_i32(out, health.current);
            put_i32(out, health.max);
        }
        if let Some(team) = self.team {
            put_u8(out, team);
        }
        if let Some(kind) = self.unit_kind {
            put_u8(out, kind);
        }
        if let Some(selected) = self.selected {
            put_u8(out, u8::from(selected));
        }
        if let Some(order) = self.order {
            match order {
                Order::Idle => put_u8(out, ORDER_IDLE),
                Order::MoveTo { x, y } => {
                    put_u8(out, ORDER_MOVE);
                    put_i32(out, x);
                    put_i32(out, y);
                }
                Order::Attack { entity } => {
                    put_u8(out, ORDER_ATTACK);
                    put_u64(out, entity.get());
                }
            }
        }
        if let Some(cooldown) = self.cooldown {
            put_u32(out, cooldown);
        }
        if let Some((kind, team)) = self.building {
            put_u8(out, kind);
            put_u8(out, team);
        }
        if let Some(projectile) = self.projectile {
            put_i32(out, projectile.damage);
            put_u8(out, projectile.team.0);
            put_u32(out, projectile.ttl);
            put_u64(out, projectile.target.get());
            put_i32(out, projectile.fx);
            put_i32(out, projectile.fy);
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
                    _ => return Err(PersistenceError::Truncated),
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
                    _ => return Err(PersistenceError::Truncated),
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

fn decode_entities(bytes: &[u8]) -> Result<(Vec<SavedEntity>, u64), PersistenceError> {
    let mut reader = Reader::new(bytes);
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
                _ => return Err(PersistenceError::Truncated),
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
fn rebuild_entities(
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

fn decode_resources(bytes: &[u8]) -> Result<[Resources; TEAM_COUNT], PersistenceError> {
    let mut reader = Reader::new(bytes);
    if reader.u32()? as usize != TEAM_COUNT {
        return Err(PersistenceError::Truncated);
    }
    let mut resources = [Resources::default(); TEAM_COUNT];
    for pool in &mut resources {
        pool.minerals = reader.i32()?;
    }
    reader.finish()?;
    Ok(resources)
}

fn decode_queues(
    bytes: &[u8],
) -> Result<[VecDeque<ProductionOrder>; TEAM_COUNT], PersistenceError> {
    let mut reader = Reader::new(bytes);
    if reader.u32()? as usize != TEAM_COUNT {
        return Err(PersistenceError::Truncated);
    }
    let mut queues: [VecDeque<ProductionOrder>; TEAM_COUNT] =
        std::array::from_fn(|_| VecDeque::new());
    for queue in &mut queues {
        let count = reader.u32()? as usize;
        // A kind byte plus a `u32` remaining count per order.
        if count > reader.remaining() / 5 {
            return Err(PersistenceError::Truncated);
        }
        for _ in 0..count {
            let kind = match reader.u8()? {
                0 => UnitKind::Infantry,
                1 => UnitKind::Tank,
                _ => return Err(PersistenceError::Truncated),
            };
            queue.push_back(ProductionOrder {
                kind,
                remaining: reader.u32()?,
            });
        }
    }
    reader.finish()?;
    Ok(queues)
}

fn required(save: &SectionedSave, key: u32) -> Result<&[u8], PersistenceError> {
    save.get(key).ok_or(PersistenceError::Truncated)
}

// --- Small little-endian codec ---------------------------------------------

fn u32_len(len: usize) -> u32 {
    u32::try_from(len).expect("snapshot section exceeds the 4 GiB limit")
}

fn put_u8(out: &mut Vec<u8>, value: u8) {
    out.push(value);
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_i32(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    put_u32(out, u32_len(bytes.len()));
    out.extend_from_slice(bytes);
}

/// Bounds-checked little-endian reader for snapshot payloads.
struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.pos
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], PersistenceError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(PersistenceError::Truncated)?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or(PersistenceError::Truncated)?;
        self.pos = end;
        Ok(slice)
    }

    fn magic(&mut self, expected: [u8; 4]) -> Result<(), PersistenceError> {
        let found: [u8; 4] = self
            .take(4)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        if found != expected {
            return Err(PersistenceError::BadMagic { expected, found });
        }
        Ok(())
    }

    fn u8(&mut self) -> Result<u8, PersistenceError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, PersistenceError> {
        let bytes: [u8; 2] = self
            .take(2)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        Ok(u16::from_le_bytes(bytes))
    }

    fn u32(&mut self) -> Result<u32, PersistenceError> {
        let bytes: [u8; 4] = self
            .take(4)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn i32(&mut self) -> Result<i32, PersistenceError> {
        let bytes: [u8; 4] = self
            .take(4)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        Ok(i32::from_le_bytes(bytes))
    }

    fn u64(&mut self) -> Result<u64, PersistenceError> {
        let bytes: [u8; 8] = self
            .take(8)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        Ok(u64::from_le_bytes(bytes))
    }

    fn bytes(&mut self) -> Result<&'a [u8], PersistenceError> {
        let len = self.u32()? as usize;
        self.take(len)
    }

    fn finish(self) -> Result<(), PersistenceError> {
        if self.pos == self.bytes.len() {
            Ok(())
        } else {
            Err(PersistenceError::TrailingBytes)
        }
    }
}
