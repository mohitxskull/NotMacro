//! Container constants, schema tags and the keyed section record.

/// Magic number at the start of every encoded [`SectionedSave`].
///
/// Distinct from the replay (`NMRP`) and single-payload save (`NMSV`) magics.
///
/// [`SectionedSave`]: super::SectionedSave
pub const SECTIONED_MAGIC: [u8; 4] = *b"NMS2";

/// Version of the sectioned container itself.
///
/// This is separate from [`Schema::CURRENT`]: the container version describes
/// the byte layout below, the schema describes the meaning of the payloads.
pub const SECTIONED_VERSION: u16 = 1;

/// A schema tag identifying what a save's section payloads mean.
///
/// The id is chosen by the game (the engine's own sectioned container uses
/// [`Schema::CURRENT`]); the version is bumped whenever the payload encoding
/// changes. Tags are stored once in the container header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Schema {
    /// Game-defined schema identifier.
    pub id: u32,
    /// Schema version, increased on incompatible payload changes.
    pub version: u16,
}

impl Default for Schema {
    fn default() -> Self {
        Self::CURRENT
    }
}

impl Schema {
    /// The schema written by this build of the sectioned container.
    pub const CURRENT: Schema = Schema { id: 1, version: 1 };

    /// Creates a schema tag.
    pub const fn new(id: u32, version: u16) -> Self {
        Self { id, version }
    }

    /// Whether data tagged `self` can be read by a reader expecting `current`.
    ///
    /// Compatibility is deliberately simple: the ids must match and the stored
    /// version must not be newer than the reader's. A newer reader can therefore
    /// read older data, while an older reader rejects data from a newer writer
    /// instead of guessing.
    pub fn is_compatible(&self, current: Schema) -> bool {
        self.id == current.id && self.version <= current.version
    }

    /// Whether two tags match exactly (same id and same version).
    ///
    /// Only the tests need exact equality; compatibility is the real contract
    /// (see [`Schema::is_compatible`]).
    #[cfg(test)]
    pub fn is_exact(&self, other: Schema) -> bool {
        self.id == other.id && self.version == other.version
    }
}

/// One keyed, opaque slice of a save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    /// Game-defined key; unique within a [`SectionedSave`].
    ///
    /// [`SectionedSave`]: super::SectionedSave
    pub key: u32,
    /// Opaque payload owned by whatever subsystem registered `key`.
    pub payload: Vec<u8>,
}

impl Section {
    /// Creates a section from a key and payload.
    pub fn new(key: u32, payload: impl Into<Vec<u8>>) -> Self {
        Self {
            key,
            payload: payload.into(),
        }
    }
}
