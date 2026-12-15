use std::io;
use std::path::PathBuf;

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
    /// The integrity checksum did not match the container contents.
    #[error("persistence checksum mismatch: stored {found:#010x}, computed {expected:#010x}")]
    ChecksumMismatch { expected: u32, found: u32 },
    /// The same section key appeared more than once in one container.
    #[error("duplicate persistence section key {key}")]
    DuplicateSection { key: u32 },
    /// Entries were not stored in non-decreasing tick order.
    #[error("persistence entries out of tick order: {previous} followed by {found}")]
    OutOfOrder { previous: u64, found: u64 },
    /// The save header disagrees with the state restored from its payload.
    #[error(
        "save header {expected_seed}/{expected_tick} does not match the restored state {found_seed}/{found_tick} (seed/tick)"
    )]
    HeaderMismatch {
        expected_seed: u64,
        expected_tick: u64,
        found_seed: u64,
        found_tick: u64,
    },
}

/// Something that can go wrong while reading or writing persistence containers
/// on the filesystem.
///
/// Kept separate from [`PersistenceError`] because IO failures carry the
/// underlying [`io::Error`] and a path, which are neither `Clone` nor
/// comparable; this type is not derivable into a value error.
#[derive(Debug, thiserror::Error)]
pub enum PersistenceIoError {
    /// The destination has no file name, so no temporary sibling can be made.
    #[error("invalid persistence path {path:?}: it has no file name")]
    InvalidPath { path: PathBuf },
    /// The temporary file could not be created or written.
    #[error("could not write {path}: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    /// The temporary file could not be flushed to disk.
    #[error("could not sync {path}: {source}")]
    Sync {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    /// The temporary file could not replace the destination.
    #[error("could not replace {path}: {source}")]
    Rename {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}
