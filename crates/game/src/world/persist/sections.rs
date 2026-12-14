//! Sectioned snapshot encoding and restore.

use std::cell::RefCell;
use std::collections::VecDeque;

use notmacro_engine::persistence::{PersistenceError, SectionedSave, Snapshot};
use notmacro_engine::sim::Simulation;

use super::super::map::{MAP_H, MAP_W};
use super::super::scratch::Scratch;
use super::super::view::ViewCache;
use super::super::{
    AiManager, CommandInbox, Game, GameOutcome, PlayerCommand, ProductionOrder, Resources,
    UnitKind, AI_TEAM, TEAM_COUNT,
};
use super::codec::{put_bytes, put_i32, put_u32, put_u64, put_u8, u32_len, Reader};
use super::entities::{decode_entities, rebuild_entities};
use super::{FORMAT_MAGIC, FORMAT_VERSION};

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
