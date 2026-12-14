//! Streaming reader for the sectioned container.

use crate::persistence::codec::Reader;
use crate::persistence::PersistenceError;

use super::schema::{Schema, Section, SECTIONED_MAGIC, SECTIONED_VERSION};

/// Walks the sections of an encoded [`SectionedSave`] one at a time.
///
/// The reader validates the header up front, then hands out sections exactly as
/// recorded. Because each section is length-prefixed, callers that reject a
/// payload can simply ask for the next section: the reader has already consumed
/// the recorded bytes.
///
/// [`SectionedSave`]: super::SectionedSave
pub struct SectionedReader<'a> {
    reader: Reader<'a>,
    seed: u64,
    tick: u64,
    schema: Schema,
    remaining: u32,
    current_key: Option<u32>,
}

impl<'a> SectionedReader<'a> {
    /// Parses and validates the header of `bytes`.
    pub fn new(bytes: &'a [u8]) -> Result<Self, PersistenceError> {
        let mut reader = Reader::new(bytes);
        reader.read_magic(SECTIONED_MAGIC)?;

        let version = reader.read_u16()?;
        if version != SECTIONED_VERSION {
            return Err(PersistenceError::UnsupportedVersion(version));
        }

        let seed = reader.read_u64()?;
        let tick = reader.read_u64()?;
        let schema = Schema::new(reader.read_u32()?, reader.read_u16()?);
        if !schema.is_compatible(Schema::CURRENT) {
            return Err(PersistenceError::UnsupportedSchema {
                id: schema.id,
                version: schema.version,
            });
        }

        let remaining = reader.read_u32()?;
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
    /// still reports the key that was read.
    pub fn next_section(&mut self) -> Result<Option<Section>, PersistenceError> {
        if self.remaining == 0 {
            return Ok(None);
        }

        self.current_key = None;
        let key = self.reader.read_u32()?;
        self.current_key = Some(key);
        let payload = self.reader.read_bytes()?.to_vec();

        self.remaining -= 1;
        self.current_key = None;
        Ok(Some(Section { key, payload }))
    }
}
