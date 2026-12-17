//! Sectioned snapshot encoding and restore.

use std::cell::RefCell;
use std::collections::{BTreeSet, VecDeque};

use notmacro_engine::prelude::Simulation;
use notmacro_engine::prelude::{ByteReader, ByteWriter, PersistenceError, SectionedSave, Snapshot};

use super::super::map::{MAP_H, MAP_W};
use super::super::scratch::Scratch;
use super::super::view::ViewCache;
use super::super::{
    AiManager, CommandInbox, Game, GameOutcome, PlayerCommand, ProductionOrder, Resources,
    UnitKind, AI_TEAM, TEAM_COUNT,
};
use super::entities::{decode_entities, rebuild_entities};
use super::{
    validate, FORMAT_MAGIC, FORMAT_VERSION, LEGACY_FORMAT_VERSION, PLACEMENT_FORMAT_VERSION,
};

// --- Section keys -----------------------------------------------------------

// Visible to the persistence tests so they can target one section by name.
pub(super) const KEY_FORMAT: u32 = 0x00;
pub(super) const KEY_SIM: u32 = 0x01;
pub(super) const KEY_TILES: u32 = 0x02;
pub(super) const KEY_ENTITIES: u32 = 0x03;
pub(super) const KEY_RESOURCES: u32 = 0x04;
pub(super) const KEY_QUEUES: u32 = 0x05;
pub(super) const KEY_OUTCOME: u32 = 0x06;
pub(super) const KEY_AI: u32 = 0x07;
pub(super) const KEY_FOG: u32 = 0x08;
pub(super) const KEY_COMMANDS: u32 = 0x09;

impl Snapshot for Game {
    fn snapshot(&self, out: &mut Vec<u8>) {
        // `Snapshot` is infallible by contract. Encoding can only fail if a
        // section exceeds the format's 32-bit length field, which cannot happen
        // for an in-memory world; in that impossible case write nothing so the
        // resulting container is rejected cleanly on restore.
        if let Ok(bytes) = self.encode_snapshot() {
            out.extend_from_slice(&bytes);
        }
    }

    /// The simulation's seed and tick, so [`SaveFile::restore_into`] can reject
    /// a container whose header disagrees with the payload.
    fn header(&self) -> Option<(u64, u64)> {
        Some((self.sim.seed, self.sim.tick))
    }

    fn restore(&mut self, bytes: &[u8]) -> Result<(), PersistenceError> {
        let save = SectionedSave::from_bytes(bytes)?;
        // --- FORMAT ---------------------------------------------------------
        let mut format = ByteReader::new(required(&save, KEY_FORMAT)?);
        format.magic(FORMAT_MAGIC)?;
        let version = format.u16()?;
        if !(LEGACY_FORMAT_VERSION..=FORMAT_VERSION).contains(&version) {
            return Err(PersistenceError::UnsupportedVersion(version));
        }
        format.finish()?;

        // --- SIM ------------------------------------------------------------
        let mut sim = Simulation::new(save.seed);
        sim.restore(required(&save, KEY_SIM)?)?;

        // --- TILES ----------------------------------------------------------
        let mut tiles_reader = ByteReader::new(required(&save, KEY_TILES)?);
        let tile_len = tiles_reader.u32()? as usize;
        let tiles = tiles_reader.take(tile_len)?.to_vec();
        tiles_reader.finish()?;
        if tiles.len() != (MAP_W * MAP_H) as usize {
            return Err(PersistenceError::Truncated);
        }

        // --- ENTITIES -------------------------------------------------------
        let (entities, next_stable_id) = decode_entities(required(&save, KEY_ENTITIES)?)?;
        let (ecs, stable_index) = rebuild_entities(&entities, version)?;
        // Current-format saves must describe a world the simulation can
        // produce: one unit per tile and no unit inside a building. Legacy
        // versions (3, 4) may carry the old overlapping spawn and are read as
        // they are; see `validate::placement`.
        validate::placement(&ecs, version)?;

        // --- RESOURCES / QUEUES / OUTCOME -----------------------------------
        let resources = decode_resources(required(&save, KEY_RESOURCES)?)?;
        let queues = decode_queues(required(&save, KEY_QUEUES)?)?;
        let mut outcome_reader = ByteReader::new(required(&save, KEY_OUTCOME)?);
        let outcome = match outcome_reader.u8()? {
            0 => GameOutcome::Ongoing,
            1 => GameOutcome::PlayerWon,
            2 => GameOutcome::PlayerLost,
            tag => return Err(PersistenceError::InvalidTag { tag }),
        };
        outcome_reader.finish()?;

        // --- AI -------------------------------------------------------------
        let mut ai = AiManager::new(AI_TEAM);
        ai.restore_state(required(&save, KEY_AI)?)?;
        // The HSM restores any roster team; the game's AI only controls its
        // own, so a save that hands it another team is rejected here.
        if ai.team() != AI_TEAM {
            return Err(PersistenceError::InvalidTag { tag: ai.team() });
        }

        // --- FOG ------------------------------------------------------------
        let mut fog_reader = ByteReader::new(required(&save, KEY_FOG)?);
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
        let mut commands = ByteReader::new(required(&save, KEY_COMMANDS)?);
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
        let pending = decode_pending(&mut commands, pending_count, next_sequence)?;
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

        // Legacy saves may carry the old overlapping spawn; repair it once so
        // an accepted save is valid (and saveable) again.
        if version < PLACEMENT_FORMAT_VERSION {
            self.migrate_legacy_placement();
        }

        // Rebuild the derived state from the restored authoritative state.
        self.rebuild_path_graph();
        self.rebuild_fog();
        if version >= PLACEMENT_FORMAT_VERSION {
            debug_assert!(
                self.scratch.placement.rebuild(&self.ecs).is_empty(),
                "restored placement must stay valid"
            );
        }
        Ok(())
    }
}

impl Game {
    /// Encodes the whole world into a sectioned container.
    fn encode_snapshot(&self) -> Result<Vec<u8>, PersistenceError> {
        self.encode_snapshot_at(FORMAT_VERSION)
    }

    /// Encodes at an explicit payload version.
    ///
    /// Tests use this to produce a genuine legacy container: patching the
    /// version bytes of a current save would invalidate the container
    /// checksum, while this path writes correct checksums for the old version.
    fn encode_snapshot_at(&self, version: u16) -> Result<Vec<u8>, PersistenceError> {
        let mut save = SectionedSave::new(self.sim.seed, self.sim.tick);

        let mut format = Vec::new();
        {
            let mut writer = ByteWriter::new(&mut format);
            writer.magic(FORMAT_MAGIC);
            writer.u16(version);
        }
        save.insert(KEY_FORMAT, format);

        let mut sim = Vec::new();
        self.sim.snapshot(&mut sim);
        save.insert(KEY_SIM, sim);

        let mut tiles = Vec::new();
        {
            let mut writer = ByteWriter::new(&mut tiles);
            writer.len_u32(self.world.tiles.len())?;
            writer.raw(&self.world.tiles);
        }
        save.insert(KEY_TILES, tiles);

        save.insert(KEY_ENTITIES, self.encode_entities(version)?);
        save.insert(KEY_RESOURCES, self.encode_resources());
        save.insert(KEY_QUEUES, self.encode_queues()?);

        let mut outcome = Vec::new();
        ByteWriter::new(&mut outcome).u8(self.outcome.code());
        save.insert(KEY_OUTCOME, outcome);

        let mut ai = Vec::new();
        self.ai.snapshot_state(&mut ai)?;
        save.insert(KEY_AI, ai);

        let mut fog = Vec::new();
        {
            let mut writer = ByteWriter::new(&mut fog);
            writer.len_u32(self.world.explored.len())?;
            for explored in &self.world.explored {
                writer.u8(u8::from(*explored));
            }
        }
        save.insert(KEY_FOG, fog);

        let mut commands = Vec::new();
        {
            let mut writer = ByteWriter::new(&mut commands);
            writer.len_u32(self.input.log.len())?;
            for (tick, command) in &self.input.log {
                writer.u64(*tick);
                writer.bytes(&command.to_bytes())?;
            }
            writer.u64(self.input.inbox.delay());
            writer.u64(self.input.inbox.next_sequence());
            writer.len_u32(self.input.inbox.len())?;
            for (tick, sequence, command) in self.input.inbox.scheduled_entries() {
                writer.u64(tick);
                writer.u64(sequence);
                writer.bytes(&command.to_bytes())?;
            }
        }
        save.insert(KEY_COMMANDS, commands);

        save.to_bytes()
    }

    fn encode_resources(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let mut writer = ByteWriter::new(&mut out);
        writer.u32(TEAM_COUNT as u32);
        for pool in &self.economy.resources {
            writer.i32(pool.minerals());
        }
        out
    }

    fn encode_queues(&self) -> Result<Vec<u8>, PersistenceError> {
        let mut out = Vec::new();
        let mut writer = ByteWriter::new(&mut out);
        writer.u32(TEAM_COUNT as u32);
        for queue in &self.economy.queues {
            writer.len_u32(queue.len())?;
            for order in queue {
                writer.u8(match order.kind {
                    UnitKind::Infantry => 0,
                    UnitKind::Tank => 1,
                });
                writer.u32(order.remaining);
            }
        }
        Ok(out)
    }

    /// Encodes a save at an explicit payload version (test helper).
    ///
    /// Lets a test produce a genuine legacy container: patching the version
    /// bytes of a current save would invalidate the container checksum and
    /// would keep the newer component encoding.
    #[cfg(test)]
    pub(crate) fn encode_snapshot_version(
        &self,
        version: u16,
    ) -> Result<Vec<u8>, PersistenceError> {
        self.encode_snapshot_at(version)
    }
}

fn decode_resources(bytes: &[u8]) -> Result<[Resources; TEAM_COUNT], PersistenceError> {
    let mut reader = ByteReader::new(bytes);
    if reader.u32()? as usize != TEAM_COUNT {
        return Err(PersistenceError::Truncated);
    }
    let mut resources = [Resources::default(); TEAM_COUNT];
    for pool in &mut resources {
        let minerals = reader.i32()?;
        // Spending is gated on `can_afford`, so a real stockpile never goes
        // negative; a negative one would only be a corrupt value.
        if minerals < 0 {
            return Err(PersistenceError::InvalidState {
                reason: "negative mineral stockpile",
            });
        }
        pool.set(minerals);
    }
    reader.finish()?;
    Ok(resources)
}

fn decode_queues(
    bytes: &[u8],
) -> Result<[VecDeque<ProductionOrder>; TEAM_COUNT], PersistenceError> {
    let mut reader = ByteReader::new(bytes);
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
        validate::queue_len(count)?;
        for _ in 0..count {
            let kind = match reader.u8()? {
                0 => UnitKind::Infantry,
                1 => UnitKind::Tank,
                tag => return Err(PersistenceError::InvalidTag { tag }),
            };
            let remaining = reader.u32()?;
            validate::production_order(kind, remaining)?;
            queue.push_back(ProductionOrder { kind, remaining });
        }
    }
    reader.finish()?;
    Ok(queues)
}

/// Decodes the pending-command entries, rejecting keys the inbox could not
/// have produced.
fn decode_pending(
    commands: &mut ByteReader<'_>,
    pending_count: usize,
    next_sequence: u64,
) -> Result<Vec<(u64, u64, PlayerCommand)>, PersistenceError> {
    // Tick + sequence + length prefix per command.
    if pending_count > commands.remaining() / 20 {
        return Err(PersistenceError::Truncated);
    }
    let mut pending = Vec::with_capacity(pending_count);
    let mut keys = BTreeSet::new();
    for _ in 0..pending_count {
        let tick = commands.u64()?;
        let sequence = commands.u64()?;
        // Two entries under the same key would silently collapse into one in
        // the inbox's map, losing a command.
        if !keys.insert((tick, sequence)) {
            return Err(PersistenceError::InvalidState {
                reason: "duplicate pending command key",
            });
        }
        // A pending command's sequence is always below the counter that will
        // be handed to the next command; otherwise the next schedule would
        // reuse its key and overwrite it.
        if sequence >= next_sequence {
            return Err(PersistenceError::InvalidState {
                reason: "next command sequence is not ahead of a pending command",
            });
        }
        let command = PlayerCommand::from_bytes(commands.bytes()?)?;
        pending.push((tick, sequence, command));
    }
    Ok(pending)
}

fn required(save: &SectionedSave, key: u32) -> Result<&[u8], PersistenceError> {
    save.get(key).ok_or(PersistenceError::Truncated)
}

#[cfg(test)]
mod tests;
