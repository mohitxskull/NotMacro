//! The [`SectionedSave`] container: encoding, decoding and tolerant loading.

use std::collections::BTreeMap;

use crate::persistence::codec;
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
    /// Keyed payloads, one per key.
    sections: Vec<Section>,
    /// Canonical `key -> sections` position. Kept in sync by the methods.
    index: BTreeMap<u32, usize>,
}

/// Equality is defined by the observable contents only: the header and the
/// ordered sections. The cached `index` is derived state and never compared.
impl PartialEq for SectionedSave {
    fn eq(&self, other: &Self) -> bool {
        self.seed == other.seed && self.tick == other.tick && self.sections == other.sections
    }
}

impl Eq for SectionedSave {}

impl SectionedSave {
    /// Creates an empty save for a simulation at `tick`.
    pub fn new(seed: u64, tick: u64) -> Self {
        Self {
            seed,
            tick,
            sections: Vec::new(),
            index: BTreeMap::new(),
        }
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

    /// Encodes the save into the versioned binary container, tagged with
    /// [`Schema::CURRENT`].
    ///
    /// This is exactly [`SectionedSave::to_bytes_with_schema`] with
    /// `Schema::CURRENT`; use that method when writing data for a different
    /// (but compatible) schema so the reader sees the tag the payloads
    /// actually follow.
    pub fn to_bytes(&self) -> Vec<u8> {
        self.to_bytes_with_schema(Schema::CURRENT)
    }

    /// Encodes the save into the versioned binary container with an explicit
    /// schema tag.
    ///
    /// The [`SectionedReader`] only accepts tags compatible with
    /// [`Schema::CURRENT`] (same id, version not newer), so `schema` is
    /// typically the current tag or an older version of it. Everything else is
    /// identical to [`SectionedSave::to_bytes`].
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
    /// ```
    pub fn to_bytes_with_schema(&self, schema: Schema) -> Vec<u8> {
        let mut out = Vec::new();
        codec::put_magic(&mut out, SECTIONED_MAGIC);
        codec::put_u16(&mut out, SECTIONED_VERSION);
        codec::put_u64(&mut out, self.seed);
        codec::put_u64(&mut out, self.tick);
        codec::put_u32(&mut out, schema.id);
        codec::put_u16(&mut out, schema.version);
        codec::put_u32(
            &mut out,
            u32::try_from(self.sections.len()).expect("too many save sections"),
        );
        for section in &self.sections {
            codec::put_u32(&mut out, section.key);
            codec::put_bytes(&mut out, &section.payload);
        }
        out
    }

    /// Decodes a save, rejecting bad magic, unknown versions, incompatible
    /// schemas, truncation and trailing bytes.
    ///
    /// Duplicate keys in the input are collapsed with last-one-wins semantics,
    /// matching [`SectionedSave::insert`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, PersistenceError> {
        let mut reader = SectionedReader::new(bytes)?;
        let mut save = SectionedSave::new(reader.seed(), reader.tick());
        while let Some(section) = reader.next_section()? {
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
    /// past the end of the input; loading then stops because the recorded end
    /// cannot be reached. Sections loaded before it remain in `self`.
    ///
    /// Header errors (bad magic, unsupported container version or schema,
    /// truncated header) and trailing bytes are returned as `Err`. A truncated
    /// section is *not* returned as `Err`: it is reported through `on_error`
    /// and the function succeeds with the sections that were complete.
    pub fn load_tolerant(
        &mut self,
        bytes: &[u8],
        mut on_error: impl FnMut(u32, PersistenceError),
    ) -> Result<(), PersistenceError> {
        let mut reader = SectionedReader::new(bytes)?;
        self.seed = reader.seed();
        self.tick = reader.tick();
        loop {
            let next = reader.next_section();
            match next {
                Ok(Some(section)) => self.insert(section.key, section.payload),
                Ok(None) => {
                    return if reader.is_empty() {
                        Ok(())
                    } else {
                        Err(PersistenceError::TrailingBytes)
                    };
                }
                Err(error) => {
                    return match reader.current_key() {
                        Some(key) => {
                            on_error(key, error);
                            Ok(())
                        }
                        None => Err(error),
                    };
                }
            }
        }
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
