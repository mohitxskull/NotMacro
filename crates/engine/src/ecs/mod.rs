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

use std::sync::Mutex;

use hecs::{Entity, World};

mod components;
mod facade;
mod ordered;

#[cfg(test)]
mod tests;

pub use components::{Health, Position, Velocity};
pub use hecs::Entity as EntityHandle;

/// A deterministic wrapper around `hecs::World`.
///
/// The inner world is private: all access goes through this facade, which
/// guarantees stable, entity-id-ordered iteration where order matters.
pub struct Ecs {
    world: World,
    /// Reusable id buffer for ordered iteration.
    ///
    /// The buffer is *taken out* of the mutex while it is in use and returned
    /// afterwards, so a callback that re-enters the ECS never deadlocks: the
    /// nested call simply finds an empty buffer and allocates its own once.
    /// `Mutex` (rather than `RefCell`) keeps `Ecs: Send + Sync`.
    ordered_scratch: Mutex<Vec<Entity>>,
}

impl Default for Ecs {
    fn default() -> Self {
        Self::new()
    }
}
