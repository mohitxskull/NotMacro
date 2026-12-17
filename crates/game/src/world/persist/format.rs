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
///
/// Version 5 enforces placement invariants on restore: no two units on one
/// tile, no unit on a building tile and no two buildings on one tile. Versions
/// 3 and 4 are still read; their overlapping occupancy (the old initial spawn
/// sampled tiles with replacement) is repaired deterministically on load, so a
/// legacy save stays valid and saveable.
///
/// Version 6 stores the formation goal (`MoveGoal`: reserved slot and blocked
/// counter) of every unit, because it steers future movement decisions.
/// Versions 3-5 are still read; their units restore with no goal and keep the
/// old single-destination behaviour.
pub(crate) const FORMAT_VERSION: u16 = 6;
/// Oldest payload version still readable.
pub(crate) const LEGACY_FORMAT_VERSION: u16 = 3;
/// First payload version that enforced placement invariants on restore.
///
/// Kept separate from [`FORMAT_VERSION`]: a later bump must not silently stop
/// validating a version that was already strict.
pub(crate) const PLACEMENT_FORMAT_VERSION: u16 = 5;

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
