//! Deterministic, fixed-tick simulation clock.
//!
//! Nothing in this module reads wall-clock time or uses a thread-local RNG.
//! Every random decision in the engine flows from a seeded generator: either
//! the ChaCha generator owned by [`Simulation`] or an independent keyed stream
//! from [`Simulation::stream`] / [`crate::rng`].
//!
//! The clock accumulator is **integer only**: elapsed time is converted once to
//! nanoseconds and stored as `nanoseconds * TICKS_PER_SECOND`, so a tick is
//! exactly `1e9` accumulator units. No `f64` accumulation and no
//! epsilon are involved, which removes drift and platform-dependent rounding
//! from tick boundaries.
//!
//! # Layout
//!
//! - `clock`: [`FixedClock`], [`Simulation`] and the integer accumulator.
//! - `rng_state`: [`RngState`], the draw-counted RNG methods and snapshots.
//! - `cadence`: [`Cadence`], the staggered per-entity work scheduler.
//! - `hash`: [`StateHash`], the deterministic state checksum accumulator.

mod cadence;
mod clock;
mod hash;
mod rng_state;

#[cfg(test)]
mod tests;

pub use cadence::Cadence;
pub use clock::{FixedClock, Simulation};
pub use hash::StateHash;
pub use rng_state::RngState;
