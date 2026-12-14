//! Save files and the game-side snapshot contract.
//!
//! The engine does not know what a game world contains. A game implements
//! [`Snapshot`] for its world, and the engine wraps the resulting bytes in a
//! versioned [`SaveFile`] together with the deterministic seed and tick.

use super::codec::{ByteReader, ByteWriter, FORMAT_VERSION};
use super::PersistenceError;

/// Magic number at the start of every encoded [`SaveFile`].
pub const SAVE_MAGIC: [u8; 4] = *b"NMSV";

/// A game world that can serialise and restore itself.
///
/// Implementations must be deterministic: the same world state must always
/// produce the same bytes, and restoring those bytes must reproduce the state
/// exactly (including anything the simulation RNG will need next).
pub trait Snapshot {
    /// Appends this state to `out`. Existing bytes in `out` are preserved.
    fn snapshot(&self, out: &mut Vec<u8>);

    /// Replaces this state with the one encoded in `bytes`.
    ///
    /// `bytes` is exactly the payload previously produced by
    /// [`Snapshot::snapshot`]; implementations should reject anything they
    /// cannot fully parse with [`PersistenceError`].
    fn restore(&mut self, bytes: &[u8]) -> Result<(), PersistenceError>;
}

/// A complete save: the simulation seed and tick plus the game payload.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SaveFile {
    seed: u64,
    tick: u64,
    payload: Vec<u8>,
}

impl SaveFile {
    /// Creates a save from its parts.
    pub fn new(seed: u64, tick: u64, payload: impl Into<Vec<u8>>) -> Self {
        Self {
            seed,
            tick,
            payload: payload.into(),
        }
    }

    /// Captures `state` through [`Snapshot`] into a new save.
    pub fn from_snapshot<S: Snapshot>(seed: u64, tick: u64, state: &S) -> Self {
        let mut payload = Vec::new();
        state.snapshot(&mut payload);
        Self::new(seed, tick, payload)
    }

    /// The seed the saved simulation was created with.
    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// The tick the payload was captured at.
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// Opaque game-defined snapshot bytes.
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// Restores this save's payload into `state`.
    pub fn restore_into<S: Snapshot>(&self, state: &mut S) -> Result<(), PersistenceError> {
        state.restore(&self.payload)
    }

    /// Encodes the save into the versioned binary container.
    ///
    /// Layout (all integers little-endian):
    ///
    /// ```text
    /// magic        [u8; 4]  b"NMSV"
    /// version      u16
    /// seed         u64
    /// tick         u64
    /// payload_len  u32
    /// payload      [u8; payload_len]
    /// ```
    pub fn to_bytes(&self) -> Result<Vec<u8>, PersistenceError> {
        let mut out = Vec::new();
        let mut writer = ByteWriter::new(&mut out);
        writer.magic(SAVE_MAGIC);
        writer.u16(FORMAT_VERSION);
        writer.u64(self.seed);
        writer.u64(self.tick);
        writer.bytes(&self.payload)?;
        Ok(out)
    }

    /// Decodes a save, rejecting bad magic, unknown versions and truncation.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, PersistenceError> {
        let mut reader = ByteReader::new(bytes);
        reader.magic(SAVE_MAGIC)?;

        let version = reader.u16()?;
        if version != FORMAT_VERSION {
            return Err(PersistenceError::UnsupportedVersion(version));
        }

        let seed = reader.u64()?;
        let tick = reader.u64()?;
        let payload = reader.bytes()?.to_vec();

        if !reader.is_empty() {
            return Err(PersistenceError::TrailingBytes);
        }

        Ok(Self {
            seed,
            tick,
            payload,
        })
    }
}
