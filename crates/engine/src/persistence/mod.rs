//! Engine-generic persistence primitives: deterministic replays and save files.
//!
//! Nothing here knows about game concepts. A game records commands and state
//! hashes into a [`Replay`], or serialises its world through the [`Snapshot`]
//! trait into a [`SaveFile`]. Every format is a magic number, a version and
//! length-prefixed little-endian sections, so old or corrupt files are rejected
//! cleanly instead of being misread.

pub(crate) mod codec;
mod error;
pub mod replay;
pub mod sectioned;
pub mod snapshot;

pub use codec::{ByteReader, ByteWriter};
pub use error::PersistenceError;
pub use replay::{Replay, ReplayPlayer, ReplayRecorder};
pub use sectioned::{
    Schema, Section, SectionedReader, SectionedSave, SECTIONED_MAGIC, SECTIONED_VERSION,
};
pub use snapshot::{SaveFile, Snapshot};

#[cfg(test)]
mod tests;
