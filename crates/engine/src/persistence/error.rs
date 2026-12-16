use std::io;
use std::path::PathBuf;

/// Something that can go wrong while encoding or decoding persisted data.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PersistenceError {
    /// The container did not start with the expected magic number.
    #[error("bad magic: expected {expected:?}, found {found:?}")]
    BadMagic {
        /// Magic the decoder expected.
        expected: [u8; 4],
        /// Magic found in the container.
        found: [u8; 4],
    },
    /// The container was written by an incompatible format version.
    #[error("unsupported format version {0}")]
    UnsupportedVersion(u16),
    /// The container carried a schema tag this build cannot read.
    #[error("unsupported schema {id:#010x} version {version}")]
    UnsupportedSchema {
        /// Game-defined schema id.
        id: u32,
        /// Schema version found in the container.
        version: u16,
    },
    /// The input ended in the middle of a section.
    #[error("unexpected end of persistence input")]
    Truncated,
    /// The input carried a tag this build does not understand.
    #[error("invalid persistence tag {tag:#04x}")]
    InvalidTag {
        /// Tag byte that was not recognised.
        tag: u8,
    },
    /// A value did not fit the format's 32-bit length or count field.
    #[error("value too large to encode in the persistence format")]
    EncodeOverflow,
    /// Bytes were left over after the last section.
    #[error("trailing bytes after the end of the persistence container")]
    TrailingBytes,
    /// The bytes decoded, but they describe a state the simulation cannot
    /// produce (an out-of-map coordinate, an unallocated entity id, a negative
    /// stockpile, a duplicated inbox key, ...).
    ///
    /// Kept apart from [`PersistenceError::Truncated`]: the payload was
    /// structurally complete, so a caller can tell a damaged file from one that
    /// is well-formed but impossible.
    #[error("invalid persisted state: {reason}")]
    InvalidState {
        /// What invariant the decoded state violated.
        reason: &'static str,
    },
    /// The integrity checksum did not match the container contents.
    #[error("persistence checksum mismatch: stored {found:#010x}, computed {expected:#010x}")]
    ChecksumMismatch {
        /// Checksum computed from the container contents.
        expected: u32,
        /// Checksum stored in the container.
        found: u32,
    },
    /// The same section key appeared more than once in one container.
    #[error("duplicate persistence section key {key}")]
    DuplicateSection {
        /// Key that appeared twice.
        key: u32,
    },
    /// Entries were not stored in non-decreasing tick order.
    #[error("persistence entries out of tick order: {previous} followed by {found}")]
    OutOfOrder {
        /// Tick of the previous entry.
        previous: u64,
        /// Tick of the out-of-order entry.
        found: u64,
    },
    /// The save header disagrees with the state restored from its payload.
    #[error(
        "save header {expected_seed}/{expected_tick} does not match the restored state {found_seed}/{found_tick} (seed/tick)"
    )]
    HeaderMismatch {
        /// Seed recorded in the save header.
        expected_seed: u64,
        /// Tick recorded in the save header.
        expected_tick: u64,
        /// Seed produced by the restored state.
        found_seed: u64,
        /// Tick produced by the restored state.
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
    InvalidPath {
        /// Path that could not be turned into a temporary sibling.
        path: PathBuf,
    },
    /// The temporary file could not be created or written.
    #[error("could not write {path}: {source}")]
    Write {
        /// Destination path being written.
        path: PathBuf,
        /// Underlying IO failure.
        #[source]
        source: io::Error,
    },
    /// The temporary file could not be flushed to disk.
    #[error("could not sync {path}: {source}")]
    Sync {
        /// Destination path being synced.
        path: PathBuf,
        /// Underlying IO failure.
        #[source]
        source: io::Error,
    },
    /// The temporary file could not replace the destination.
    #[error("could not replace {path}: {source}")]
    Rename {
        /// Destination path being replaced.
        path: PathBuf,
        /// Underlying IO failure.
        #[source]
        source: io::Error,
    },
}
