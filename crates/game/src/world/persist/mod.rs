//! [`Snapshot`] for the RTS game: a real state snapshot, not a replay.
//!
//! ## Approach: sectioned state snapshot
//!
//! The payload is a [`SectionedSave`](notmacro_engine::prelude::SectionedSave)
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
//! | `0x01` | `SIM`       | [`Simulation::snapshot`](notmacro_engine::prelude::Simulation) (tick, seed, RNG, accumulator) |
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
//! spawn. Cross-entity references (`CombatTarget`, `Projectile::target`) store
//! that stable id, never a `hecs` handle. The `ENTITIES` section is therefore a
//! list of `(StableId, component bundle)` records plus the `next_stable_id`
//! counter, and restore simply spawns the records in ascending `StableId` order
//! into a fresh world and builds the `StableId -> Entity` index. `hecs` is free
//! to hand out any ids or generations: no persistent state depends on them.
//!
//! This replaces the old approach of storing `Entity::to_bits()` and driving
//! the `hecs` allocator (despawn/respawn LIFO) until the generation bits
//! matched, which depended on allocator internals.
//!
//! References are validated against the *allocated* id space
//! (`< next_stable_id`), not the live entity set: a projectile may legitimately
//! outlive its target, and combat runs before cleanup, so a reference to an
//! already-despawned id is valid persistent state. Ids that were never handed
//! out are rejected.
//!
//! ## Stable-id space
//!
//! The id-keyed tables ([`StableIndex`], the scratch position tables) are
//! live-sized hash tables, so memory follows the live entity set rather than
//! the largest id ever issued: a crafted save with a huge id counter, or a long
//! match whose id stream grows with every projectile, no longer drives the
//! allocation. Restore still rejects `next_stable_id == u64::MAX`, the one
//! counter value that cannot be incremented again.
//!
//! [`StableIndex`]: crate::world::identity::StableIndex

mod entities;
mod format;
mod migrate;
mod sections;
mod validate;

#[cfg(test)]
mod tests;

pub(super) use format::{
    FORMAT_MAGIC, FORMAT_VERSION, LEGACY_FORMAT_VERSION, PLACEMENT_FORMAT_VERSION,
};
