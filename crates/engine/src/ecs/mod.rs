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
//! since the previous call. hecs 0.11 has no `Added<T>`/`Changed<T>` query
//! filters, so the engine implements the equivalent by diffing a per-type
//! snapshot against the world (see `changes`).
//!
//! # Snapshots
//!
//! The engine has no game components, so it cannot implement
//! [`Snapshot`](crate::persistence::Snapshot) for a game world. A game does it
//! on top of the ordered iteration helpers:
//!
//! ```ignore
//! fn snapshot(&self, out: &mut Vec<u8>) {
//!     let ids = self.ecs.entity_ids_ordered();
//!     put_u32(out, ids.len() as u32);
//!     for id in ids {
//!         put_u64(out, id.to_bits().get());
//!         self.ecs.query_one_with::<(&Position, &Health), _>(id, |(p, h)| {
//!             put_i32(out, p.x); put_i32(out, p.y);
//!             put_i32(out, h.current); put_i32(out, h.max);
//!         });
//!     }
//! }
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

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::sync::Mutex;

use hecs::World;

mod changes;
mod command_queue;
mod components;
mod facade;
mod ordered;

#[cfg(test)]
mod tests;

pub use changes::Changes;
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
    /// Per-component-type change snapshots, keyed by `TypeId`.
    ///
    /// `Any + Send + Sync` keeps `Ecs: Send + Sync`; the concrete value is
    /// always a `changes::ChangeTrack<T>`.
    changes: HashMap<TypeId, Box<dyn Any + Send + Sync>>,
}

impl Default for Ecs {
    fn default() -> Self {
        Self::new()
    }
}
