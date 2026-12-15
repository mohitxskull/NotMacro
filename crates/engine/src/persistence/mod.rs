//! Engine-generic persistence primitives: deterministic replays and save files.
//!
//! Nothing here knows about game concepts. A game records commands and state
//! hashes into a [`Replay`], or serialises its world through the [`Snapshot`]
//! trait into a [`SaveFile`]. Every format is a magic number, a version and
//! length-prefixed little-endian sections, so old or corrupt files are rejected
//! cleanly instead of being misread.

pub(crate) mod codec;
mod error;
mod io;
pub mod replay;
pub mod sectioned;
pub mod snapshot;

pub use codec::{crc32, ByteReader, ByteWriter};
pub use error::{PersistenceError, PersistenceIoError};
pub use io::write_atomic;
pub use replay::{Replay, ReplayPlayer, ReplayRecorder, REPLAY_FORMAT_VERSION};
pub use sectioned::{
    Schema, Section, SectionedReader, SectionedSave, SECTIONED_MAGIC, SECTIONED_VERSION,
};
pub use snapshot::{SaveFile, Snapshot, SAVE_FORMAT_VERSION};

#[cfg(test)]
mod tests;
