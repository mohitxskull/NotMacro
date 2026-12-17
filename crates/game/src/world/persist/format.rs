//! Save-format constants and the [`Game`] snapshot entry point.

use notmacro_engine::prelude::{PersistenceError, Snapshot};

use super::super::Game;

/// Magic at the start of the `FORMAT` section.
pub(crate) const FORMAT_MAGIC: [u8; 4] = *b"NMG1";
/// Version of the section payloads below. Bumped when their meaning changes.
///
/// Version 2 stores the pending inbox exactly: input delay, next sequence and
/// each pending command's `(tick, sequence)` key, so a restore reproduces the
/// inbox (and therefore the state checksum) bit for bit.
///
/// Version 3 stores game-owned stable identity in `ENTITIES` (`next_stable_id`
/// plus one `StableId` per record) instead of `hecs` handle bits.
///
/// Version 4 splits combat state out of the order: `ENTITIES` gains a
/// combat-target component flag and `AttackMoveTo`/`Hold` order tags. Version 3
/// is still read (its legacy `Attack` order becomes `Idle` + a target); older
/// saves are rejected with [`PersistenceError::UnsupportedVersion`].
pub(crate) const FORMAT_VERSION: u16 = 4;
/// Previous payload version, kept readable for compatibility.
pub(crate) const LEGACY_FORMAT_VERSION: u16 = 3;

impl Game {
    /// Restores a snapshot payload into a fresh [`Game::empty`] world.
    ///
    /// This is the cheap load path: no procedural map, armies, path graph or
    /// fog pass is built first only to be overwritten by the restore.
    pub fn from_snapshot(seed: u64, bytes: &[u8]) -> Result<Self, PersistenceError> {
        let mut game = Self::empty(seed);
        game.restore(bytes)?;
        Ok(game)
    }
}
