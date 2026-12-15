//! Thin deterministic facade over `hecs::World`.
//!
//! The engine ECS is deliberately generic: it only ships primitive,
//! genre-agnostic components ([`Position`], [`Velocity`], [`Health`]). Game
//! specific components live in the game crate.
//!
//! Components are plain, `Copy` data. No component ever stores an `f32` or a
//! wall-clock value. Entity removal is always performed in ascending entity
//! id order so that iteration order never depends on archetype internals, and
//! the inner [`hecs::World`] is private so callers cannot accidentally rely on
//! its storage-order iteration.
//!
//! # Deferred mutation
//!
//! [`CommandQueue`] records structural changes (spawn, despawn, insert,
//! remove) and applies them at an explicit [`CommandQueue::flush`] barrier, so a
//! system can request them while holding the borrows it already has.
//!
//! # Change detection
//!
//! [`Ecs::changes`] reports which entities gained, lost or mutated a component
//! since the previous read. hecs 0.11 has no `Added<T>`/`Changed<T>` query
//! filters, so mutation sites mark per-type dirty sets and reads drain them
//! (see `changes` for the exact one-read semantics). A report costs
//! O(changed), not O(world).
//!
//! # Snapshots
//!
//! The engine has no game components, so it cannot implement
//! [`Snapshot`](crate::persistence::Snapshot) for a game world. A game does it
//! on top of the ordered iteration helpers:
//!
//! ```
//! # use notmacro_engine::ecs::{Ecs, Health, Position};
//! # fn put_u32(out: &mut Vec<u8>, value: u32) { out.extend_from_slice(&value.to_le_bytes()); }
//! # fn put_u64(out: &mut Vec<u8>, value: u64) { out.extend_from_slice(&value.to_le_bytes()); }
//! # fn put_i32(out: &mut Vec<u8>, value: i32) { out.extend_from_slice(&value.to_le_bytes()); }
//! # let mut ecs = Ecs::new();
//! # ecs.spawn((Position::new(1, 2), Health::new(5)));
//! let mut out = Vec::new();
//! let ids = ecs.entity_ids_ordered();
//! put_u32(&mut out, ids.len() as u32);
//! for id in ids {
//!     put_u64(&mut out, id.to_bits().get());
//!     ecs.query_one_with::<(&Position, &Health), _>(id, |(p, h)| {
//!         put_i32(&mut out, p.x); put_i32(&mut out, p.y);
//!         put_i32(&mut out, h.current); put_i32(&mut out, h.max);
//!     });
//! }
//! assert!(!out.is_empty());
//! ```
//!
//! Restoring mirrors it: read the id, then use [`Ecs::get_mut`] per component.
//! Iterating by ascending entity id is what makes the bytes reproducible.
//!
//! # Layout
//!
//! - `components`: [`Position`], [`Velocity`] and [`Health`].
//! - `facade`: the [`Ecs`] world facade and single-entity access.
//! - `ordered`: deterministic, entity-id-ordered iteration.
//! - `changes`: per-component-type change detection.
//! - `command_queue`: deferred structural mutation.

use std::sync::Mutex;

use hecs::World;

mod changes;
mod command_queue;
mod components;
mod facade;
mod ordered;

#[cfg(test)]
mod tests;

pub use changes::{Changes, Mut};
pub use command_queue::CommandQueue;
pub use components::{Health, Position, Velocity};
pub use hecs::Entity as EntityHandle;
pub use ordered::OrderedQuery;

/// A deterministic wrapper around `hecs::World`.
///
/// The inner world is private: all access goes through this facade, which
/// guarantees stable, entity-id-ordered iteration where order matters.
pub struct Ecs {
    world: World,
    /// Reusable scratch (and per-version id cache) for ordered iteration.
    ///
    /// `Mutex` (rather than `RefCell`) keeps `Ecs: Send + Sync`. The `&self`
    /// helpers take the scratch out of the slot while a callback runs, so a
    /// callback that re-enters the ECS never deadlocks; the `&mut self`
    /// variants bypass the lock entirely.
    ordered: Mutex<OrderedQuery>,
    /// Bumped on every structural change routed through the facade.
    ///
    /// The ordered id cache compares this counter, so a stale cache is never
    /// observed even if entity ids are recycled.
    structural_version: u64,
    /// Per-component-type dirty tracks, keyed by `TypeId`.
    ///
    /// Each value is a `changes::ChangeTrack<T>`; the type-erased trait keeps
    /// `Ecs: Send + Sync` and lets spawn/despawn mark tracks from a `TypeId`
    /// alone.
    changes: changes::ChangeMap,
}

impl Default for Ecs {
    fn default() -> Self {
        Self::new()
    }
}
