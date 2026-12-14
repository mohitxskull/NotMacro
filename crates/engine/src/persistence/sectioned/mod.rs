//! Keyed, length-prefixed save sections for forward/backward-compatible saves.
//!
//! [`SaveFile`](super::SaveFile) stores one opaque payload. A game that grows
//! over time usually wants independent pieces (world, entities, UI state, mods)
//! to evolve separately, so this module adds [`SectionedSave`]: the same seed
//! and tick header, followed by any number of keyed sections.
//!
//! Every section is length-prefixed, which is what makes tolerant loading
//! possible: a reader always knows where a section ends and can advance to that
//! point even when it does not understand (or cannot parse) the payload. Keys
//! are plain `u32`s chosen by the game; unknown keys are simply carried along.
//!
//! # Semantics
//!
//! * Unknown keys are kept (and can be ignored by a handler) rather than
//!   rejected, so a newer save can still be partially loaded by an older build.
//! * Payload-level corruption is detected by the consumer's handler. Both
//!   [`SectionedSave::load_tolerant`] and [`SectionedSave::restore_known`]
//!   continue with the next section after a failure, because the length prefix
//!   lets them seek to the recorded end.
//! * Structural corruption (a length that runs past the end of the input) is
//!   reported with the section key and stops loading; there is no recorded end
//!   to seek to.
//! * A [`Schema`] tag in the header lets a reader reject a save written by an
//!   incompatible schema instead of misinterpreting its sections.

mod reader;
mod schema;
mod writer;

#[cfg(test)]
mod tests;

pub use reader::SectionedReader;
pub use schema::{Schema, Section, SECTIONED_MAGIC, SECTIONED_VERSION};
pub use writer::SectionedSave;
