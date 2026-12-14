//! Engine-generic 2D particle system (presentation only).
//!
//! This module knows only about pooled particles, emitter ranges and a render
//! path that submits them through [`crate::renderer::Renderer`]. It has no
//! game-specific concepts (entities, damage, explosions). A game maps its own
//! events onto [`Emitter`]s (see the demo policy in the game crate).
//!
//! # Determinism
//!
//! Particles are **presentation only** and never enter the simulation or its
//! checksum. [`Particles::update`] integrates against a frame delta and may be
//! called with a wall-clock delta; the random source is an
//! [`Rng64`](crate::rng::Rng64) seeded from
//! a presentation seed supplied by the caller, never the simulation RNG. Given
//! the same seed and the same sequence of calls the pool evolves identically,
//! which is all the determinism the effects need.
//!
//! # Blending
//!
//! Particles are submitted as the renderer's ordinary circles/quads, so they
//! use the renderer's alpha blending (`SRC_ALPHA, ONE_MINUS_SRC_ALPHA`). Additive
//! looking effects are produced with bright, high-alpha colours that fade to a
//! zero alpha over their lifetime (see [`Emitter::end_color`]).
//!
//! # Pooling
//!
//! [`Particles`] pre-allocates a fixed number of slots and never allocates
//! again. Spawning is a ring write: when the pool is full the slot written
//! longest ago is overwritten, so a burst can never grow the pool. There are no
//! globals or `static mut`.
//!
//! # Layout
//!
//! - `particle`: [`Particle`], [`ParticleShape`] and the [`Range`] sampler.
//! - `emitter`: [`Emitter`] configuration.
//! - `system`: [`Particles`], the fixed-capacity ring pool and its render path.

mod emitter;
mod particle;
mod system;

#[cfg(test)]
mod tests;

pub use emitter::Emitter;
pub use particle::{Particle, ParticleShape, Range};
pub use system::{Particles, MAX_DT};
