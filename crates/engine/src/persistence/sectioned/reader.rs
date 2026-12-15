//! Streaming reader for the sectioned container.

use crate::persistence::codec::{self, ByteReader};
use crate::persistence::PersistenceError;

use super::schema::{Schema, Section, SECTIONED_MAGIC, SECTIONED_VERSION};

/// Walks the sections of an encoded [`SectionedSave`] one at a time.
///
/// The reader validates the trailing checksum and the header up front, then
/// hands out sections exactly as recorded. Because each section is
/// length-prefixed, callers that reject a payload can simply ask for the next
/// section: the reader has already consumed the recorded bytes.
///
/// [`SectionedSave`]: super::SectionedSave
pub struct SectionedReader<'a> {
    reader: ByteReader<'a>,
    seed: u64,
    tick: u64,
    schema: Schema,
    remaining: u32,
    current_key: Option<u32>,
    failure: Option<PersistenceError>,
}

impl<'a> SectionedReader<'a> {
    /// Parses and validates `bytes` against [`Schema::CURRENT`].
    pub fn new(bytes: &'a [u8]) -> Result<Self, PersistenceError> {
        Self::new_with_schema(bytes, Schema::CURRENT)
    }

    /// Parses and validates `bytes` against the caller's `expected` schema.
    ///
    /// The stored tag must be compatible with `expected` (same id, not newer).
    /// This is how a game reads back saves written under its own schema id
    /// instead of the engine's [`Schema::CURRENT`].
    pub fn new_with_schema(bytes: &'a [u8], expected: Schema) -> Result<Self, PersistenceError> {
        let (body, stored) = codec::split_tail(bytes)?;
        let mut reader = ByteReader::new(body);
        reader.magic(SECTIONED_MAGIC)?;
        codec::verify_checksum(body, stored)?;

        let version = reader.u16()?;
        if version != SECTIONED_VERSION {
            return Err(PersistenceError::UnsupportedVersion(version));
        }

        let seed = reader.u64()?;
        let tick = reader.u64()?;
        let schema = Schema::new(reader.u32()?, reader.u16()?);
        if !schema.is_compatible(expected) {
            return Err(PersistenceError::UnsupportedSchema {
                id: schema.id,
                version: schema.version,
            });
        }

        let remaining = reader.u32()?;
        // A section is at least a key and a length prefix. Checking before
        // allocating keeps a corrupt count from requesting huge memory.
        if remaining as usize > reader.remaining() / 8 {
            return Err(PersistenceError::Truncated);
        }

        Ok(Self {
            reader,
            seed,
            tick,
            schema,
            remaining,
            current_key: None,
            failure: None,
        })
    }

    /// The simulation seed from the header.
    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// The tick from the header.
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// The schema tag from the header.
    pub fn schema(&self) -> Schema {
        self.schema
    }

    /// How many sections have not been read yet.
    pub fn remaining_sections(&self) -> u32 {
        self.remaining
    }

    /// Whether all bytes of the container have been consumed.
    pub fn is_empty(&self) -> bool {
        self.reader.is_empty()
    }

    /// Key of the section being read, when its header was parsed but its
    /// payload could not be.
    pub fn current_key(&self) -> Option<u32> {
        self.current_key
    }

    /// Reads the next section, or `None` once the header's count is exhausted.
    ///
    /// A payload whose length runs past the end of the input yields
    /// [`PersistenceError::Truncated`]; [`SectionedReader::current_key`] then
    /// still reports the key that was read. After any error the reader is
    /// poisoned: every later call returns the same error instead of misreading
    /// the remaining bytes.
    pub fn next_section(&mut self) -> Result<Option<Section>, PersistenceError> {
        if let Some(failure) = &self.failure {
            return Err(failure.clone());
        }
        match self.read_next_section() {
            Ok(section) => Ok(section),
            Err(error) => {
                self.failure = Some(error.clone());
                Err(error)
            }
        }
    }

    /// The unchecked body of [`SectionedReader::next_section`].
    fn read_next_section(&mut self) -> Result<Option<Section>, PersistenceError> {
        if self.remaining == 0 {
            return Ok(None);
        }

        self.current_key = None;
        let key = self.reader.u32()?;
        self.current_key = Some(key);
        let payload = self.reader.bytes()?.to_vec();

        self.remaining -= 1;
        self.current_key = None;
        Ok(Some(Section { key, payload }))
    }
}
