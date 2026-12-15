//! Save files and the game-side snapshot contract.
//!
//! The engine does not know what a game world contains. A game implements
//! [`Snapshot`] for its world, and the engine wraps the resulting bytes in a
//! versioned [`SaveFile`] together with the deterministic seed and tick.

use super::codec::{self, ByteReader, ByteWriter};
use super::PersistenceError;

/// Magic number at the start of every encoded [`SaveFile`].
pub const SAVE_MAGIC: [u8; 4] = *b"NMSV";

/// Version of the single-payload save container.
///
/// Separate from [`REPLAY_FORMAT_VERSION`](super::REPLAY_FORMAT_VERSION) and
/// [`SECTIONED_VERSION`](super::SECTIONED_VERSION): bumping one format must not
/// make the others unreadable.
pub const SAVE_FORMAT_VERSION: u16 = 1;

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

    /// The `(seed, tick)` the restored state carries, when it tracks them.
    ///
    /// [`SaveFile::restore_into`] uses this to cross-check the container header
    /// against the payload after restoring. The default `None` skips the check;
    /// states that duplicate the seed and tick inside their payload (such as a
    /// simulation) should return them so a mismatched header is caught.
    fn header(&self) -> Option<(u64, u64)> {
        None
    }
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
    ///
    /// When the restored state reports a header through [`Snapshot::header`],
    /// its seed and tick must match this save's; otherwise
    /// [`PersistenceError::HeaderMismatch`] is returned. The state has already
    /// been restored at that point, so a caller that treats the mismatch as
    /// fatal should discard it.
    pub fn restore_into<S: Snapshot>(&self, state: &mut S) -> Result<(), PersistenceError> {
        state.restore(&self.payload)?;
        if let Some((seed, tick)) = state.header() {
            if seed != self.seed || tick != self.tick {
                return Err(PersistenceError::HeaderMismatch {
                    expected_seed: self.seed,
                    expected_tick: self.tick,
                    found_seed: seed,
                    found_tick: tick,
                });
            }
        }
        Ok(())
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
    /// checksum     u32      CRC-32 of every preceding byte
    /// ```
    pub fn to_bytes(&self) -> Result<Vec<u8>, PersistenceError> {
        let mut out = Vec::new();
        {
            let mut writer = ByteWriter::new(&mut out);
            writer.magic(SAVE_MAGIC);
            writer.u16(SAVE_FORMAT_VERSION);
            writer.u64(self.seed);
            writer.u64(self.tick);
            writer.bytes(&self.payload)?;
        }
        codec::append_checksum(&mut out);
        Ok(out)
    }

    /// Decodes a save, rejecting bad magic, unknown versions, a bad checksum
    /// and truncation.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, PersistenceError> {
        Self::from_bytes_with(bytes, |version, _body| {
            Err(PersistenceError::UnsupportedVersion(version))
        })
    }

    /// Decodes a save, migrating an older container through `migrate`.
    ///
    /// `migrate` is called with the stored version and the body after the
    /// version field (checksum already verified) when that version is not
    /// [`SAVE_FORMAT_VERSION`]; it must return the body in the current layout.
    /// Returning [`PersistenceError::UnsupportedVersion`] keeps the strict
    /// behaviour of [`SaveFile::from_bytes`].
    pub fn from_bytes_with(
        bytes: &[u8],
        migrate: impl FnOnce(u16, &[u8]) -> Result<Vec<u8>, PersistenceError>,
    ) -> Result<Self, PersistenceError> {
        let (body, stored) = codec::split_tail(bytes)?;
        let mut reader = ByteReader::new(body);
        reader.magic(SAVE_MAGIC)?;
        codec::verify_checksum(body, stored)?;
        let version = reader.u16()?;
        let rest_len = reader.remaining();
        let rest = reader.take(rest_len)?;

        let migrated: Vec<u8>;
        let rest: &[u8] = if version == SAVE_FORMAT_VERSION {
            rest
        } else {
            migrated = migrate(version, rest)?;
            &migrated
        };

        let mut reader = ByteReader::new(rest);
        let seed = reader.u64()?;
        let tick = reader.u64()?;
        let payload = reader.bytes()?.to_vec();
        reader.finish()?;

        Ok(Self {
            seed,
            tick,
            payload,
        })
    }
}
