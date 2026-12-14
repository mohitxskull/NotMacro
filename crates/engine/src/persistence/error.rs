/// Something that can go wrong while encoding or decoding persisted data.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PersistenceError {
    /// The container did not start with the expected magic number.
    #[error("bad magic: expected {expected:?}, found {found:?}")]
    BadMagic { expected: [u8; 4], found: [u8; 4] },
    /// The container was written by an incompatible format version.
    #[error("unsupported format version {0}")]
    UnsupportedVersion(u16),
    /// The container carried a schema tag this build cannot read.
    #[error("unsupported schema {id:#010x} version {version}")]
    UnsupportedSchema { id: u32, version: u16 },
    /// The input ended in the middle of a section.
    #[error("unexpected end of persistence input")]
    Truncated,
    /// The input carried a tag this build does not understand.
    #[error("invalid persistence tag {tag:#04x}")]
    InvalidTag { tag: u8 },
    /// A value did not fit the format's 32-bit length or count field.
    #[error("value too large to encode in the persistence format")]
    EncodeOverflow,
    /// Bytes were left over after the last section.
    #[error("trailing bytes after the end of the persistence container")]
    TrailingBytes,
}
