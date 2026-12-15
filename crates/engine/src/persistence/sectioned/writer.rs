//! The [`SectionedSave`] container: encoding, decoding and tolerant loading.

use std::collections::{BTreeMap, BTreeSet};

use crate::persistence::codec::{self, ByteWriter};
use crate::persistence::PersistenceError;

use super::reader::SectionedReader;
use super::schema::{Schema, Section, SECTIONED_MAGIC, SECTIONED_VERSION};

/// A save made of the simulation header plus any number of keyed sections.
///
/// Keys are unique: [`SectionedSave::insert`] replaces an existing section with
/// the same key. Order is insertion order (or the order read from a file).
///
/// Lookups go through a canonical `key -> position` index, so
/// [`SectionedSave::insert`] and [`SectionedSave::get`] are `O(log n)` instead
/// of scanning every section. The sections themselves are private: iterate them
/// with [`SectionedSave::iter`] so the index cannot drift out of sync.
#[derive(Clone, Debug, Default)]
pub struct SectionedSave {
    /// The seed the saved simulation was created with.
    pub seed: u64,
    /// The tick the sections were captured at.
    pub tick: u64,
    /// The schema tag the payloads follow (see [`SectionedSave::schema`]).
    schema: Schema,
    /// Keyed payloads, one per key.
    sections: Vec<Section>,
    /// Canonical `key -> sections` position. Kept in sync by the methods.
    index: BTreeMap<u32, usize>,
}

/// Equality is defined by the observable contents only: the header and the
/// ordered sections. The cached `index` is derived state and never compared.
impl PartialEq for SectionedSave {
    fn eq(&self, other: &Self) -> bool {
        self.seed == other.seed
            && self.tick == other.tick
            && self.schema == other.schema
            && self.sections == other.sections
    }
}

impl Eq for SectionedSave {}

impl SectionedSave {
    /// Creates an empty save for a simulation at `tick`, tagged with
    /// [`Schema::CURRENT`].
    pub fn new(seed: u64, tick: u64) -> Self {
        Self::new_with_schema(seed, tick, Schema::CURRENT)
    }

    /// Creates an empty save tagged with an explicit schema.
    pub fn new_with_schema(seed: u64, tick: u64, schema: Schema) -> Self {
        Self {
            seed,
            tick,
            schema,
            sections: Vec::new(),
            index: BTreeMap::new(),
        }
    }

    /// The schema tag stored in the header.
    pub fn schema(&self) -> Schema {
        self.schema
    }

    /// Inserts `payload` under `key`, replacing the existing section if any.
    ///
    /// Replacing keeps the section's original position; a new key is appended.
    pub fn insert(&mut self, key: u32, payload: impl Into<Vec<u8>>) {
        let payload = payload.into();
        if let Some(&position) = self.index.get(&key) {
            self.sections[position].payload = payload;
        } else {
            self.index.insert(key, self.sections.len());
            self.sections.push(Section { key, payload });
        }
    }

    /// Returns the payload stored under `key`, if any.
    pub fn get(&self, key: u32) -> Option<&[u8]> {
        let position = *self.index.get(&key)?;
        Some(self.sections[position].payload.as_slice())
    }

    /// Removes the section stored under `key`, returning its payload.
    ///
    /// Later sections shift down by one, so their index entries are updated;
    /// the relative order of the remaining sections is preserved.
    pub fn remove(&mut self, key: u32) -> Option<Vec<u8>> {
        let position = self.index.remove(&key)?;
        let section = self.sections.remove(position);
        for slot in self.index.values_mut() {
            if *slot > position {
                *slot -= 1;
            }
        }
        Some(section.payload)
    }

    /// Number of sections.
    pub fn len(&self) -> usize {
        self.sections.len()
    }

    /// Iterates over the stored sections in insertion (file) order.
    pub fn iter(&self) -> impl Iterator<Item = &Section> + '_ {
        self.sections.iter()
    }

    /// Whether the save has no sections.
    pub fn is_empty(&self) -> bool {
        self.sections.is_empty()
    }

    /// Encodes the save into the versioned binary container, tagged with the
    /// schema this save carries.
    pub fn to_bytes(&self) -> Result<Vec<u8>, PersistenceError> {
        self.to_bytes_with_schema(self.schema)
    }

    /// Encodes the save into the versioned binary container with an explicit
    /// schema tag.
    ///
    /// The [`SectionedReader`] only accepts tags compatible with the schema it
    /// was given (same id, version not newer), so `schema` is typically the
    /// save's own tag or an older version of it. Everything else is identical
    /// to [`SectionedSave::to_bytes`].
    ///
    /// Layout (all integers little-endian):
    ///
    /// ```text
    /// magic          [u8; 4]  b"NMS2"
    /// version        u16      SECTIONED_VERSION
    /// seed           u64
    /// tick           u64
    /// schema_id      u32
    /// schema_version u16
    /// section_count  u32
    ///   key          u32
    ///   len          u32
    ///   payload      [u8; len]
    /// ... repeated section_count times ...
    /// checksum       u32      CRC-32 of every preceding byte
    /// ```
    pub fn to_bytes_with_schema(&self, schema: Schema) -> Result<Vec<u8>, PersistenceError> {
        let mut out = Vec::new();
        {
            let mut writer = ByteWriter::new(&mut out);
            writer.magic(SECTIONED_MAGIC);
            writer.u16(SECTIONED_VERSION);
            writer.u64(self.seed);
            writer.u64(self.tick);
            writer.u32(schema.id);
            writer.u16(schema.version);
            writer.len_u32(self.sections.len())?;
            for section in &self.sections {
                writer.u32(section.key);
                writer.bytes(&section.payload)?;
            }
        }
        codec::append_checksum(&mut out);
        Ok(out)
    }

    /// Decodes a save, rejecting bad magic, unknown versions, incompatible
    /// schemas, a bad checksum, duplicate keys, truncation and trailing bytes.
    ///
    /// The header's schema tag is preserved on the returned save, so a later
    /// [`SectionedSave::to_bytes`] writes the same tag back.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, PersistenceError> {
        Self::from_bytes_with_schema(bytes, Schema::CURRENT)
    }

    /// Decodes a save whose payloads follow the caller's `expected` schema.
    ///
    /// The stored tag must be compatible with `expected` (same id, not newer).
    pub fn from_bytes_with_schema(
        bytes: &[u8],
        expected: Schema,
    ) -> Result<Self, PersistenceError> {
        let mut reader = SectionedReader::new_with_schema(bytes, expected)?;
        let mut save =
            SectionedSave::new_with_schema(reader.seed(), reader.tick(), reader.schema());
        while let Some(section) = reader.next_section()? {
            if save.index.contains_key(&section.key) {
                return Err(PersistenceError::DuplicateSection { key: section.key });
            }
            save.insert(section.key, section.payload);
        }
        if !reader.is_empty() {
            return Err(PersistenceError::TrailingBytes);
        }
        Ok(save)
    }

    /// Loads as many sections as possible from `bytes` into `self`.
    ///
    /// Sections are merged into this save (same-key sections are replaced,
    /// other existing keys are kept), and unknown keys are loaded like any
    /// other. `on_error` is called for a section whose declared payload runs
    /// past the end of the input, or for a duplicated key in the input; loading
    /// then stops only for the truncated section, because the recorded end
    /// cannot be reached.
    ///
    /// `self` is only modified when this returns `Ok`: a header error or
    /// trailing bytes leave it untouched, while the tolerant case (a truncated
    /// section reported through `on_error`) commits the sections read before
    /// it. A truncated section is *not* returned as `Err`.
    pub fn load_tolerant(
        &mut self,
        bytes: &[u8],
        on_error: impl FnMut(u32, PersistenceError),
    ) -> Result<(), PersistenceError> {
        self.load_tolerant_with_schema(bytes, Schema::CURRENT, on_error)
    }

    /// [`SectionedSave::load_tolerant`] for a non-default `expected` schema.
    pub fn load_tolerant_with_schema(
        &mut self,
        bytes: &[u8],
        expected: Schema,
        mut on_error: impl FnMut(u32, PersistenceError),
    ) -> Result<(), PersistenceError> {
        let mut reader = SectionedReader::new_with_schema(bytes, expected)?;
        let seed = reader.seed();
        let tick = reader.tick();
        let schema = reader.schema();

        // Stage everything first: the header and sections are committed only
        // once the input is known to be loadable, so an error cannot leave the
        // target half overwritten.
        let mut loaded = Vec::new();
        let mut seen = BTreeSet::new();
        loop {
            match reader.next_section() {
                Ok(Some(section)) => {
                    if !seen.insert(section.key) {
                        on_error(
                            section.key,
                            PersistenceError::DuplicateSection { key: section.key },
                        );
                    }
                    loaded.push(section);
                }
                Ok(None) => {
                    if !reader.is_empty() {
                        return Err(PersistenceError::TrailingBytes);
                    }
                    break;
                }
                Err(error) => match reader.current_key() {
                    Some(key) => {
                        on_error(key, error);
                        break;
                    }
                    None => return Err(error),
                },
            }
        }

        self.seed = seed;
        self.tick = tick;
        self.schema = schema;
        for section in loaded {
            self.insert(section.key, section.payload);
        }
        Ok(())
    }

    /// Calls `handler` for every section, collecting the failures.
    ///
    /// The handler decides which keys it knows. Returning `Err` marks that
    /// section as failed but does not stop the walk: because every section is
    /// length-prefixed, the next one is still restored normally. The returned
    /// vector holds `(key, error)` for each failure, in section order.
    pub fn restore_known(
        &self,
        mut handler: impl FnMut(u32, &[u8]) -> Result<(), PersistenceError>,
    ) -> Vec<(u32, PersistenceError)> {
        let mut errors = Vec::new();
        for section in &self.sections {
            if let Err(error) = handler(section.key, &section.payload) {
                errors.push((section.key, error));
            }
        }
        errors
    }
}
