//! Deterministic replay recording and playback.
//!
//! A replay stores the simulation seed, the commands the game applied and the
//! state checksums it computed at chosen ticks. Because the engine is
//! deterministic, replaying the same commands from the same seed must reach the
//! same state, which the checksums verify.
//!
//! Commands are kept sorted by tick. Within one tick they stay in the order
//! they were recorded, and that is the order the game must apply them in.

use super::codec::{self, Reader, FORMAT_VERSION};
use super::PersistenceError;

/// Magic number at the start of every encoded [`Replay`].
pub const REPLAY_MAGIC: [u8; 4] = *b"NMRP";

/// A finished, immutable replay.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Replay {
    seed: u64,
    commands: Vec<(u64, Vec<u8>)>,
    checksums: Vec<(u64, u64)>,
}

impl Replay {
    /// The simulation seed the replay was recorded from.
    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// Recorded commands as `(tick, payload)`, sorted by tick.
    pub fn commands(&self) -> &[(u64, Vec<u8>)] {
        &self.commands
    }

    /// Recorded state checksums as `(tick, hash)`, sorted by tick.
    pub fn checksums(&self) -> &[(u64, u64)] {
        &self.checksums
    }

    /// Encodes the replay into the versioned binary container.
    ///
    /// Layout (all integers little-endian):
    ///
    /// ```text
    /// magic      [u8; 4]  b"NMRP"
    /// version    u16
    /// seed       u64
    /// cmd_count  u32
    ///   tick     u64
    ///   len      u32
    ///   payload  [u8; len]
    /// ... repeated cmd_count times ...
    /// sum_count  u32
    ///   tick     u64
    ///   hash     u64
    /// ... repeated sum_count times ...
    /// ```
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        codec::put_magic(&mut out, REPLAY_MAGIC);
        codec::put_u16(&mut out, FORMAT_VERSION);
        codec::put_u64(&mut out, self.seed);

        codec::put_u32(
            &mut out,
            u32::try_from(self.commands.len()).expect("too many replay commands"),
        );
        for (tick, payload) in &self.commands {
            codec::put_u64(&mut out, *tick);
            codec::put_bytes(&mut out, payload);
        }

        codec::put_u32(
            &mut out,
            u32::try_from(self.checksums.len()).expect("too many replay checksums"),
        );
        for (tick, hash) in &self.checksums {
            codec::put_u64(&mut out, *tick);
            codec::put_u64(&mut out, *hash);
        }
        out
    }

    /// Decodes a replay, rejecting bad magic, unknown versions and truncation.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, PersistenceError> {
        let mut reader = Reader::new(bytes);
        reader.read_magic(REPLAY_MAGIC)?;

        let version = reader.read_u16()?;
        if version != FORMAT_VERSION {
            return Err(PersistenceError::UnsupportedVersion(version));
        }

        let seed = reader.read_u64()?;

        let command_count = reader.read_u32()? as usize;
        // Each command needs at least a tick and a length prefix. Checking
        // before allocating keeps a corrupt count from requesting huge memory.
        if command_count > reader.remaining() / 12 {
            return Err(PersistenceError::Truncated);
        }
        let mut commands = Vec::with_capacity(command_count);
        for _ in 0..command_count {
            let tick = reader.read_u64()?;
            let payload = reader.read_bytes()?.to_vec();
            commands.push((tick, payload));
        }

        let checksum_count = reader.read_u32()? as usize;
        if checksum_count > reader.remaining() / 16 {
            return Err(PersistenceError::Truncated);
        }
        let mut checksums = Vec::with_capacity(checksum_count);
        for _ in 0..checksum_count {
            let tick = reader.read_u64()?;
            let hash = reader.read_u64()?;
            checksums.push((tick, hash));
        }

        if !reader.is_empty() {
            return Err(PersistenceError::TrailingBytes);
        }

        Ok(Self {
            seed,
            commands,
            checksums,
        })
    }
}

/// Builds a [`Replay`] incrementally.
///
/// Commands and checksums are inserted in tick order; entries recorded for the
/// same tick keep their recording order.
#[derive(Clone, Debug)]
pub struct ReplayRecorder {
    seed: u64,
    commands: Vec<(u64, Vec<u8>)>,
    checksums: Vec<(u64, u64)>,
}

impl ReplayRecorder {
    /// Starts a recording for a simulation created with `seed`.
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            commands: Vec::new(),
            checksums: Vec::new(),
        }
    }

    /// Records one command for `tick`.
    ///
    /// Recording is a plain append (`O(1)`); tick order is established once in
    /// [`ReplayRecorder::finish`]. Commands recorded for the same tick keep the
    /// order in which they were passed in, because the sort is stable.
    pub fn record_command(&mut self, tick: u64, payload: impl Into<Vec<u8>>) {
        self.commands.push((tick, payload.into()));
    }

    /// Records the state checksum observed at the end of `tick`.
    ///
    /// Appended like commands; [`ReplayRecorder::finish`] sorts by tick.
    pub fn record_checksum(&mut self, tick: u64, hash: u64) {
        self.checksums.push((tick, hash));
    }

    /// Seals the recording into a [`Replay`].
    ///
    /// Commands and checksums are sorted by tick exactly once. The sort is
    /// stable, so entries recorded for the same tick stay in submission order
    /// (which is the order the game must replay them in).
    pub fn finish(mut self) -> Replay {
        self.commands.sort_by_key(|(tick, _)| *tick);
        self.checksums.sort_by_key(|(tick, _)| *tick);
        Replay {
            seed: self.seed,
            commands: self.commands,
            checksums: self.checksums,
        }
    }
}

/// Plays a [`Replay`] back one tick at a time.
///
/// Commands are handed out in recorded order and never twice. Checksums can be
/// verified at any time without consuming anything.
#[derive(Clone, Debug)]
pub struct ReplayPlayer {
    replay: Replay,
    next_command: usize,
}

impl ReplayPlayer {
    /// Wraps a finished replay for playback.
    pub fn new(replay: Replay) -> Self {
        Self {
            replay,
            next_command: 0,
        }
    }

    /// The seed the replayed simulation must be created with.
    pub fn seed(&self) -> u64 {
        self.replay.seed
    }

    /// The underlying replay.
    pub fn replay(&self) -> &Replay {
        &self.replay
    }

    /// Returns every not-yet-consumed command recorded at or before `tick`,
    /// in recorded order.
    ///
    /// Using `<=` means a caller that advances in larger steps (or skips an
    /// empty tick) never loses a command. Each command is returned exactly
    /// once.
    pub fn commands_for_tick(&mut self, tick: u64) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        while let Some((command_tick, payload)) = self.replay.commands.get(self.next_command) {
            if *command_tick > tick {
                break;
            }
            out.push(payload.clone());
            self.next_command += 1;
        }
        out
    }

    /// Compares `hash` against the checksum recorded for `tick`.
    ///
    /// Returns `None` when the replay has no checksum for that tick, otherwise
    /// `Some(true)` on a match and `Some(false)` on a mismatch.
    ///
    /// Checksums are tick-sorted (see [`ReplayRecorder::finish`]), so this is a
    /// binary search. When several checksums were recorded for the same tick,
    /// the first one recorded is used, which is the same entry a linear scan
    /// would have found.
    pub fn verify_checksum(&self, tick: u64, hash: u64) -> Option<bool> {
        let checksums = &self.replay.checksums;
        let at = checksums.partition_point(|(recorded_tick, _)| *recorded_tick < tick);
        checksums
            .get(at)
            .filter(|(recorded_tick, _)| *recorded_tick == tick)
            .map(|(_, expected)| *expected == hash)
    }

    /// Whether every recorded command has been consumed.
    pub fn is_finished(&self) -> bool {
        self.next_command >= self.replay.commands.len()
    }
}
