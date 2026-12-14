//! [`Snapshot`] for the RTS game: a real state snapshot, not a replay.
//!
//! ## Approach: sectioned state snapshot
//!
//! The payload is a [`SectionedSave`](notmacro_engine::persistence::SectionedSave)
//! (magic `NMS2`, `Schema::CURRENT` = `{ id: 1, version: 1 }`) carrying one
//! length-prefixed section per concern. Restoring rebuilds the world directly
//! from those sections: there is no re-simulation, so restore cost does not
//! depend on the saved tick.
//!
//! ## Section keys
//!
//! | key    | name        | contents                                             |
//! |--------|-------------|------------------------------------------------------|
//! | `0x00` | `FORMAT`    | `NMG1` magic + `u16` payload version                  |
//! | `0x01` | `SIM`       | [`Simulation::snapshot`](notmacro_engine::sim::Simulation) (tick, seed, RNG, accumulator) |
//! | `0x02` | `TILES`     | tilemap bytes                                        |
//! | `0x03` | `ENTITIES`  | `next_stable_id` + every entity: stable id + bundle  |
//! | `0x04` | `RESOURCES` | per-team mineral stockpiles                          |
//! | `0x05` | `QUEUES`    | per-team production queues                           |
//! | `0x06` | `OUTCOME`   | match outcome                                        |
//! | `0x07` | `AI`        | AI team + behaviour-stack state                      |
//! | `0x08` | `FOG`       | sticky `explored` bitmap                             |
//! | `0x09` | `COMMANDS`  | applied command log + pending commands               |
//!
//! ## Rebuilt after restore (derived, never stored)
//!
//! * `visible` fog and the fog refcounts: rebuilt from the restored ECS with
//!   [`Game::rebuild_fog`] (`explored` is history, so it *is* stored).
//! * the multi-level component graph: rebuilt from the tilemap.
//! * cached flow fields: dropped; they are recomputed on demand.
//! * scratch buffers, event queues and the render cache: reset.
//!
//! ## Entity identity
//!
//! Each entity carries a game-owned [`StableId`], assigned monotonically at
//! spawn. Cross-entity references (`Order::Attack`, `Projectile::target`) store
//! that stable id, never a `hecs` handle. The `ENTITIES` section is therefore a
//! list of `(StableId, component bundle)` records plus the `next_stable_id`
//! counter, and restore simply spawns the records in ascending `StableId` order
//! into a fresh world and builds the `StableId -> Entity` index. `hecs` is free
//! to hand out any ids or generations: no persistent state depends on them.
//!
//! This replaces the old approach of storing `Entity::to_bits()` and driving
//! the `hecs` allocator (despawn/respawn LIFO) until the generation bits
//! matched, which depended on allocator internals.

mod codec;
mod entities;
mod sections;

use notmacro_engine::persistence::{PersistenceError, Snapshot};

use super::Game;

/// Magic at the start of the `FORMAT` section.
const FORMAT_MAGIC: [u8; 4] = *b"NMG1";
/// Version of the section payloads below. Bumped when their meaning changes.
///
/// Version 2 stores the pending inbox exactly: input delay, next sequence and
/// each pending command's `(tick, sequence)` key, so a restore reproduces the
/// inbox (and therefore the state checksum) bit for bit.
///
/// Version 3 stores game-owned stable identity in `ENTITIES` (`next_stable_id`
/// plus one `StableId` per record) instead of `hecs` handle bits. Older saves
/// are rejected with [`PersistenceError::UnsupportedVersion`].
const FORMAT_VERSION: u16 = 3;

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
