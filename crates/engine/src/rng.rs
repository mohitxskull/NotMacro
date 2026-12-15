//! Keyed, deterministic random streams.
//!
//! A single global RNG shared by every system makes results depend on the
//! *order* in which systems draw. [`stream`] instead derives an independent
//! generator from a key `(seed, system, tick, entity)`, so each system (and
//! each entity within it) receives its own reproducible sequence regardless of
//! execution order.
//!
//! Everything here is integer based and platform independent: no wall clock,
//! no thread-local state, no globals.
//!
//! # Relationship to the simulation RNG
//!
//! The engine has two deterministic random facilities with different roles:
//!
//! - The **authoritative simulation RNG** is the seeded ChaCha20 generator
//!   owned by [`crate::sim::Simulation`], with its serialisable state in
//!   [`crate::sim::RngState`]. Gameplay draws go through
//!   `Simulation::next_u32`/`random_range`, and the draw counter is part of the
//!   state checksum.
//! - The **derived keyed streams** in this module ([`stream`], [`Rng64`]) are a
//!   pure function of a key rather than mutable shared state. They are used
//!   where order independence matters (parallel map, AI tie-breaks, cosmetic
//!   variance) and never advance the simulation RNG.
//!
//! Both are deterministic for the same seed, but only the simulation RNG is
//! authoritative: a keyed stream is reproducible from its key alone and is
//! never part of the saved simulation state.

/// Golden-ratio increment used by SplitMix64.
const GAMMA: u64 = 0x9e37_79b9_7f4a_7c15;

/// Avalanche constants from the original SplitMix64 mixer.
const MIX_A: u64 = 0xbf58_476d_1ce4_e5b9;
const MIX_B: u64 = 0x94d0_49bb_1331_11eb;

/// A tiny, fully deterministic 64-bit PRNG (SplitMix64).
///
/// The generator is a counter plus a fixed avalanche function. It has a
/// period of `2^64`, needs no allocation, and produces identical output on
/// every platform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    /// Creates a generator from an arbitrary 64-bit seed.
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// Stateless mixing function.
    ///
    /// Returns the *first* output the generator would produce if seeded with
    /// `x`: it adds `GAMMA` and runs the avalanche. Useful to fold several
    /// key fields into one well-distributed `u64`.
    pub fn mix(mut x: u64) -> u64 {
        x = x.wrapping_add(GAMMA);
        x = (x ^ (x >> 30)).wrapping_mul(MIX_A);
        x = (x ^ (x >> 27)).wrapping_mul(MIX_B);
        x ^ (x >> 31)
    }

    /// Returns the next 64-bit output and advances the stream.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(GAMMA);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(MIX_A);
        z = (z ^ (z >> 27)).wrapping_mul(MIX_B);
        z ^ (z >> 31)
    }
}

/// A keyed random stream built on [`SplitMix64`].
///
/// Obtain one with [`stream`] (or [`crate::sim::Simulation::stream`]) rather
/// than sharing a single generator across systems.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rng64 {
    inner: SplitMix64,
}

impl Rng64 {
    /// Creates a stream directly from a pre-mixed 64-bit key.
    ///
    /// Prefer [`stream`], which documents the key layout.
    pub fn from_key(key: u64) -> Self {
        Self {
            inner: SplitMix64::new(key),
        }
    }

    /// Returns the next 64-bit output.
    pub fn next_u64(&mut self) -> u64 {
        self.inner.next_u64()
    }

    /// Returns the next 32-bit output (the high half of a 64-bit draw).
    pub fn next_u32(&mut self) -> u32 {
        (self.inner.next_u64() >> 32) as u32
    }

    /// Returns a float in `[0, 1)`.
    ///
    /// **For rendering, audio and cosmetic variance only.** `f32` must never
    /// decide a simulation position, damage roll or any other authoritative
    /// game state: use the integer methods for that.
    pub fn f32_01(&mut self) -> f32 {
        // 24 bits is exactly the f32 mantissa precision, so this is uniform
        // over the representable values in [0, 1) without rounding up to 1.0.
        const SCALE: f32 = 1.0 / 16_777_216.0; // 1 / 2^24
        (self.next_u64() >> 40) as f32 * SCALE
    }

    /// Returns an unbiased integer in `0..bound`.
    ///
    /// `bound == 0` returns `0` (there is nothing to choose from).
    pub fn range_u32(&mut self, bound: u32) -> u32 {
        if bound == 0 {
            return 0;
        }
        // Reject the short tail so every value has the same probability.
        let threshold = bound.wrapping_neg() % bound;
        loop {
            let r = self.next_u32();
            if r >= threshold {
                return r % bound;
            }
        }
    }
}

/// Named system identifiers used as the `system` field of a stream key.
///
/// Games may define their own, but keeping the engine-wide ones here avoids
/// accidental collisions. `0` is reserved for "unspecified".
pub mod system {
    /// Default id when a caller has no specific system.
    pub const UNSPECIFIED: u32 = 0;
    /// Terrain / world generation.
    pub const MAPGEN: u32 = 1;
    /// Entity spawning and entity-level decisions.
    pub const ENTITIES: u32 = 2;
    /// Agent / decision AI.
    pub const AI: u32 = 3;
    /// Conflict resolution.
    pub const COMBAT: u32 = 4;
    /// Production and economy.
    pub const ECONOMY: u32 = 5;
    /// Random world events.
    pub const EVENTS: u32 = 6;
    /// Cosmetic render variance (never authoritative state).
    pub const RENDER_VARIANCE: u32 = 7;
}

/// Domain constant mixed into the seed before any other field.
///
/// Keeps the seed field from being the identity at the start of the chain (so
/// `seed = 0` is not a special "no field" input).
const SEED_DOMAIN: u64 = 0x243f_6a88_85a3_08d3;

/// Builds an independent stream for `(system, entity)` at `tick`.
///
/// # Key layout
///
/// The four fields are folded into one `u64` by sequential SplitMix64 mixing,
/// each field entering its own stage through addition (never XOR at the same
/// stage as another field):
///
/// ```text
/// k0 = mix(seed ^ SEED_DOMAIN)
/// k1 = mix(k0 + u64(system))
/// k2 = mix(k1 + tick)
/// k3 = mix(k2 + entity)
/// state = k3
/// ```
///
/// Because each step runs the full avalanche, changing any single field
/// changes the resulting sequence. Note that the folded key is only 64 bits,
/// so distinct keys can still collide by chance (birthday bound); this is a
/// stream separator, not a collision-free encoding. The same key always yields
/// the same sequence, on every platform and in every run.
pub fn stream(seed: u64, system: u32, tick: u64, entity: u64) -> Rng64 {
    let k0 = SplitMix64::mix(seed ^ SEED_DOMAIN);
    let k1 = SplitMix64::mix(k0.wrapping_add(u64::from(system)));
    let k2 = SplitMix64::mix(k1.wrapping_add(tick));
    let k3 = SplitMix64::mix(k2.wrapping_add(entity));
    Rng64::from_key(k3)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn take(rng: &mut Rng64, n: usize) -> Vec<u64> {
        (0..n).map(|_| rng.next_u64()).collect()
    }

    #[test]
    fn same_key_same_sequence() {
        let mut a = stream(42, system::ENTITIES, 7, 100);
        let mut b = stream(42, system::ENTITIES, 7, 100);
        assert_eq!(take(&mut a, 32), take(&mut b, 32));
    }

    #[test]
    fn different_keys_diverge() {
        let base = take(&mut stream(42, system::ENTITIES, 7, 100), 8);

        assert_ne!(base, take(&mut stream(43, system::ENTITIES, 7, 100), 8));
        assert_ne!(base, take(&mut stream(42, system::AI, 7, 100), 8));
        assert_ne!(base, take(&mut stream(42, system::ENTITIES, 8, 100), 8));
        assert_ne!(base, take(&mut stream(42, system::ENTITIES, 7, 101), 8));
    }

    #[test]
    fn adjacent_fields_do_not_cancel() {
        // seed and system used to share one XOR stage, so 42 ^ 2 == 43 ^ 3
        // made these two "different" streams identical.
        assert_ne!(
            take(&mut stream(42, system::ENTITIES, 0, 0), 4),
            take(&mut stream(43, system::AI, 0, 0), 4)
        );
    }

    #[test]
    fn streams_are_independent() {
        let mut a = stream(1, system::MAPGEN, 0, 0);
        let mut b = stream(1, system::MAPGEN, 0, 1);

        let b_first = b.next_u64();
        // Drawing from `a` must not disturb `b`.
        let _ = take(&mut a, 1000);
        assert_eq!(b.next_u64(), {
            let mut fresh = stream(1, system::MAPGEN, 0, 1);
            let _ = fresh.next_u64();
            fresh.next_u64()
        });
        assert_eq!(b_first, stream(1, system::MAPGEN, 0, 1).next_u64());
    }

    #[test]
    fn f32_is_in_unit_interval_and_range_is_bounded() {
        let mut rng = stream(9, system::EVENTS, 3, 4);
        for _ in 0..10_000 {
            let f = rng.f32_01();
            assert!((0.0..1.0).contains(&f));
            assert!(rng.range_u32(17) < 17);
        }
        assert_eq!(rng.range_u32(0), 0);
        assert_eq!(rng.range_u32(1), 0);
    }

    #[test]
    fn range_covers_all_values() {
        let mut rng = stream(5, system::COMBAT, 0, 0);
        let mut seen = [false; 6];
        for _ in 0..600 {
            seen[rng.range_u32(6) as usize] = true;
        }
        assert!(seen.iter().all(|&hit| hit));
    }
}
