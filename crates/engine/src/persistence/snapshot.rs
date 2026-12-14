//! Save files and the game-side snapshot contract.
//!
//! The engine does not know what a game world contains. A game implements
//! [`Snapshot`] for its world, and the engine wraps the resulting bytes in a
//! versioned [`SaveFile`] together with the deterministic seed and tick.

use super::codec::{self, Reader, FORMAT_VERSION};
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
    /// The seed the saved simulation was created with.
    pub seed: u64,
    /// The tick the payload was captured at.
    pub tick: u64,
    /// Opaque game-defined snapshot bytes.
    pub payload: Vec<u8>,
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
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        codec::put_magic(&mut out, SAVE_MAGIC);
        codec::put_u16(&mut out, FORMAT_VERSION);
        codec::put_u64(&mut out, self.seed);
        codec::put_u64(&mut out, self.tick);
        codec::put_bytes(&mut out, &self.payload);
        out
    }

    /// Decodes a save, rejecting bad magic, unknown versions and truncation.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, PersistenceError> {
        let mut reader = Reader::new(bytes);
        reader.read_magic(SAVE_MAGIC)?;

        let version = reader.read_u16()?;
        if version != FORMAT_VERSION {
            return Err(PersistenceError::UnsupportedVersion(version));
        }

        let seed = reader.read_u64()?;
        let tick = reader.read_u64()?;
        let payload = reader.read_bytes()?.to_vec();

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
