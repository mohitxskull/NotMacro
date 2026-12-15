//! Deterministic replay recording and playback.
//!
//! A replay stores the simulation seed, the commands the game applied and the
//! state checksums it computed at chosen ticks. Because the engine is
//! deterministic, replaying the same commands from the same seed must reach the
//! same state, which the checksums verify.
//!
//! Commands are kept sorted by tick. Within one tick they stay in the order
//! they were recorded, and that is the order the game must apply them in.

use super::codec::{self, ByteReader, ByteWriter};
use super::PersistenceError;

/// Magic number at the start of every encoded [`Replay`].
pub const REPLAY_MAGIC: [u8; 4] = *b"NMRP";

/// Version of the replay container.
///
/// Separate from [`SAVE_FORMAT_VERSION`](super::SAVE_FORMAT_VERSION) and
/// [`SECTIONED_VERSION`](super::SECTIONED_VERSION): bumping one format must not
/// make the others unreadable.
pub const REPLAY_FORMAT_VERSION: u16 = 1;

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
    /// checksum   u32      CRC-32 of every preceding byte
    /// ```
    pub fn to_bytes(&self) -> Result<Vec<u8>, PersistenceError> {
        let mut out = Vec::new();
        {
            let mut writer = ByteWriter::new(&mut out);
            writer.magic(REPLAY_MAGIC);
            writer.u16(REPLAY_FORMAT_VERSION);
            writer.u64(self.seed);

            writer.len_u32(self.commands.len())?;
            for (tick, payload) in &self.commands {
                writer.u64(*tick);
                writer.bytes(payload)?;
            }

            writer.len_u32(self.checksums.len())?;
            for (tick, hash) in &self.checksums {
                writer.u64(*tick);
                writer.u64(*hash);
            }
        }
        codec::append_checksum(&mut out);
        Ok(out)
    }

    /// Decodes a replay, rejecting bad magic, unknown versions, a bad checksum,
    /// truncation and entries that are not in non-decreasing tick order.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, PersistenceError> {
        Self::from_bytes_with(bytes, |version, _body| {
            Err(PersistenceError::UnsupportedVersion(version))
        })
    }

    /// Decodes a replay, migrating an older container through `migrate`.
    ///
    /// `migrate` is called with the stored version and the body after the
    /// version field (checksum already verified) when that version is not
    /// [`REPLAY_FORMAT_VERSION`]; it must return the body in the current layout.
    /// Returning [`PersistenceError::UnsupportedVersion`] keeps the strict
    /// behaviour of [`Replay::from_bytes`].
    pub fn from_bytes_with(
        bytes: &[u8],
        migrate: impl FnOnce(u16, &[u8]) -> Result<Vec<u8>, PersistenceError>,
    ) -> Result<Self, PersistenceError> {
        let (body, stored) = codec::split_tail(bytes)?;
        let mut reader = ByteReader::new(body);
        reader.magic(REPLAY_MAGIC)?;
        codec::verify_checksum(body, stored)?;
        let version = reader.u16()?;
        let rest_len = reader.remaining();
        let rest = reader.take(rest_len)?;

        let migrated: Vec<u8>;
        let rest: &[u8] = if version == REPLAY_FORMAT_VERSION {
            rest
        } else {
            migrated = migrate(version, rest)?;
            &migrated
        };

        let mut reader = ByteReader::new(rest);
        let seed = reader.u64()?;

        let command_count = reader.u32()? as usize;
        // Each command needs at least a tick and a length prefix. Checking
        // before allocating keeps a corrupt count from requesting huge memory.
        if command_count > reader.remaining() / 12 {
            return Err(PersistenceError::Truncated);
        }
        let mut commands = Vec::with_capacity(command_count);
        let mut previous: Option<u64> = None;
        for _ in 0..command_count {
            let tick = reader.u64()?;
            if let Some(previous) = previous {
                if tick < previous {
                    return Err(PersistenceError::OutOfOrder {
                        previous,
                        found: tick,
                    });
                }
            }
            previous = Some(tick);
            let payload = reader.bytes()?.to_vec();
            commands.push((tick, payload));
        }

        let checksum_count = reader.u32()? as usize;
        if checksum_count > reader.remaining() / 16 {
            return Err(PersistenceError::Truncated);
        }
        let mut checksums = Vec::with_capacity(checksum_count);
        previous = None;
        for _ in 0..checksum_count {
            let tick = reader.u64()?;
            if let Some(previous) = previous {
                if tick < previous {
                    return Err(PersistenceError::OutOfOrder {
                        previous,
                        found: tick,
                    });
                }
            }
            previous = Some(tick);
            let hash = reader.u64()?;
            checksums.push((tick, hash));
        }

        reader.finish()?;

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

    /// Compares `hash` against the checksums recorded for `tick`.
    ///
    /// Returns `None` when the replay has no checksum for that tick, `Some(true)`
    /// when every recorded checksum for the tick matches `hash`, and
    /// `Some(false)` when at least one differs. Checking all duplicates matters:
    /// conflicting checksums for one tick mean the replay itself is suspect.
    ///
    /// Checksums are tick-sorted (see [`ReplayRecorder::finish`]), so this is a
    /// binary search.
    pub fn verify_checksum(&self, tick: u64, hash: u64) -> Option<bool> {
        let checksums = &self.replay.checksums;
        let start = checksums.partition_point(|(recorded_tick, _)| *recorded_tick < tick);
        let mut found = false;
        let mut all_match = true;
        for (recorded_tick, expected) in &checksums[start..] {
            if *recorded_tick != tick {
                break;
            }
            found = true;
            all_match &= *expected == hash;
        }
        found.then_some(all_match)
    }

    /// Whether every recorded command has been consumed.
    pub fn is_finished(&self) -> bool {
        self.next_command >= self.replay.commands.len()
    }
}
