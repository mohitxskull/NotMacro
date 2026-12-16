//! Serialisable RNG state and the draw-counted random methods of
//! [`Simulation`].
//!
//! This is the **authoritative** simulation RNG: a seeded ChaCha20 generator
//! whose position and draw count are saved and restored exactly. The keyed
//! SplitMix streams in [`crate::rng`] are a separate, derived facility used for
//! order-independent draws; they never advance this generator. See the
//! [`crate::rng`] module docs for the split.

use rand::RngExt;

use crate::persistence::{ByteReader, ByteWriter, PersistenceError};
use crate::rng::Rng64;

use super::clock::Simulation;
use super::hash::StateHash;

/// Largest word position the ChaCha20 generator can address: a `u64` block
/// counter times 16 words per block.
const MAX_WORD_POS: u128 = 1 << 68;

/// A serialisable snapshot of a [`Simulation`]'s random source and clock.
///
/// `word_pos` is the ChaCha20 stream offset in 32-bit words as reported by
/// `rand_chacha`'s `get_word_pos`/`set_word_pos`. Those APIs make the restore
/// **exact**: the generator is a pure function of its seed, stream and word
/// position, and every draw consumes whole words, so replaying from the same
/// position reproduces the same sequence. `Simulation` never changes the stream
/// from the seed-derived default, so it is not stored here.
///
/// `draws` is the bookkeeping counter behind [`Simulation::draws`] and
/// [`Simulation::rng_state_fingerprint`]; it is restored alongside the
/// generator so the fingerprint matches too.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RngState {
    /// Seed the generator was created from.
    pub seed: u64,
    /// Simulation tick at capture time.
    pub tick: u64,
    /// Offset from the start of the ChaCha20 stream, in 32-bit words.
    pub word_pos: u128,
    /// Number of draws made through this simulation's RNG methods.
    pub draws: u64,
}

impl Simulation {
    /// Draws one uniformly distributed `u32` from the seeded RNG.
    pub fn next_u32(&mut self) -> u32 {
        self.draws = self.draws.wrapping_add(1);
        rand::Rng::next_u32(&mut self.rng)
    }

    /// Draws one integer in `range` from the seeded RNG (e.g. `0..10`).
    ///
    /// This is the only sanctioned way to draw a range: the generator is
    /// private so every draw is counted for
    /// [`Simulation::rng_state_fingerprint`].
    pub fn random_range<T, R>(&mut self, range: R) -> T
    where
        T: rand::distr::uniform::SampleUniform,
        R: rand::distr::uniform::SampleRange<T>,
    {
        self.draws = self.draws.wrapping_add(1);
        self.rng.random_range(range)
    }

    /// Number of draws made through [`Simulation::next_u32`] /
    /// [`Simulation::random_range`] since the last [`Simulation::reset`].
    pub fn draws(&self) -> u64 {
        self.draws
    }

    /// Fingerprint of the RNG's observable state: `seed`, `tick`, the exact
    /// stream position (`word_pos`) and the draw counter.
    ///
    /// Two simulations with the same seed that have consumed the same number of
    /// draws at the same tick fingerprint identically. Including the stream
    /// position (not just the draw count) makes any divergence observable even
    /// when the counter happens to line up. Including it in a state checksum
    /// makes any divergence in RNG consumption observable even when the
    /// resulting entities happen to look the same.
    pub fn rng_state_fingerprint(&self) -> u64 {
        let mut hash = StateHash::new();
        hash.add_u64(self.seed);
        hash.add_u64(self.tick);
        hash.add_u128(self.rng.get_word_pos());
        hash.add_u64(self.draws);
        hash.finish()
    }

    /// Captures the generator position and the bookkeeping counters.
    ///
    /// Restoring the returned value with [`Simulation::restore_rng_state`]
    /// makes every subsequent draw identical to the captured run.
    pub fn rng_state(&self) -> RngState {
        RngState {
            seed: self.seed,
            tick: self.tick,
            word_pos: self.rng.get_word_pos(),
            draws: self.draws,
        }
    }

    /// Restores a generator position captured by [`Simulation::rng_state`].
    ///
    /// The generator is rebuilt from `state.seed` and seeked to
    /// `state.word_pos`; `tick` and the draw counter are restored as well. The
    /// accumulator is clock state, not RNG state, and is left untouched (use
    /// [`Simulation::snapshot`] / [`Simulation::restore`] for a full capture).
    ///
    /// `word_pos` addresses the 68-bit ChaCha20 stream; bits above that range
    /// are ignored (the underlying `set_word_pos` truncates them), unlike
    /// [`Simulation::restore`], which rejects an out-of-range position.
    pub fn restore_rng_state(&mut self, state: &RngState) {
        self.seed = state.seed;
        self.tick = state.tick;
        self.draws = state.draws;
        self.rng = Self::seeded_rng(state.seed);
        self.rng.set_word_pos(state.word_pos);
    }

    /// Appends this simulation's complete state to `out`.
    ///
    /// The payload is `tick, seed, word_pos, draws, accumulator_ns`, all
    /// little-endian. It is self-contained and exact: restoring it reproduces
    /// the next tick, the next RNG draw and the buffered time.
    ///
    /// This is the engine half of a save; a game snapshots its world into the
    /// same buffer (see [`crate::persistence::Snapshot`] and
    /// [`crate::ecs::Ecs`]) and records the seed/tick in a
    /// [`crate::persistence::SaveFile`].
    pub fn snapshot(&self, out: &mut Vec<u8>) {
        let mut writer = ByteWriter::new(out);
        writer.u64(self.tick);
        writer.u64(self.seed);
        writer.u128(self.rng.get_word_pos());
        writer.u64(self.draws);
        writer.u64(self.acc_ns);
    }

    /// Restores state written by [`Simulation::snapshot`].
    ///
    /// Nothing is changed if `bytes` is malformed, has trailing data, or holds
    /// out-of-range values: `acc_ns` strictly above
    /// [`MAX_ACCUMULATOR_NS`](super::clock::MAX_ACCUMULATOR_NS) (the cap
    /// [`Simulation::accumulate`] saturates at, so the cap itself and every
    /// other public-API state round-trip while an all-ones corrupted payload is
    /// rejected) or `word_pos` beyond the generator's addressable range (a
    /// corrupted position would silently truncate the RNG sequence). `tick` is
    /// a free-running counter with no invalid value.
    pub fn restore(&mut self, bytes: &[u8]) -> Result<(), PersistenceError> {
        let mut reader = ByteReader::new(bytes);
        let tick = reader.u64()?;
        let seed = reader.u64()?;
        let word_pos = reader.u128()?;
        let draws = reader.u64()?;
        let acc_ns = reader.u64()?;
        if !reader.is_empty() {
            return Err(PersistenceError::TrailingBytes);
        }
        // `word_pos` is a 68-bit stream address; `set_word_pos` ignores the
        // upper bits, so a larger stored value would not round-trip.
        if acc_ns > super::clock::MAX_ACCUMULATOR_NS || word_pos >= MAX_WORD_POS {
            // `PersistenceError` has no dedicated "value out of range" variant
            // yet; `EncodeOverflow` is the existing "value too large" signal.
            return Err(PersistenceError::EncodeOverflow);
        }

        self.tick = tick;
        self.seed = seed;
        self.draws = draws;
        self.acc_ns = acc_ns;
        self.rng = Self::seeded_rng(seed);
        self.rng.set_word_pos(word_pos);
        Ok(())
    }

    /// Returns an independent, reproducible stream for `(system, entity)` at
    /// the current tick.
    ///
    /// The stream is keyed on `(self.seed, system, self.tick, entity)`; see
    /// [`crate::rng::stream`] for the key layout. Drawing from it never
    /// advances `self.rng`, so systems cannot perturb each other's randomness
    /// by changing execution order.
    pub fn stream(&self, system: u32, entity: u64) -> Rng64 {
        crate::rng::stream(self.seed, system, self.tick, entity)
    }

    /// Parallel map whose results are stored by input index.
    ///
    /// This is [`crate::jobs::par_map_deterministic`] exposed on the
    /// simulation: the output is identical to a sequential `map` for any worker
    /// count, because results are written to index-addressed slots rather than
    /// appended in completion order.
    ///
    /// Parallel-safe hook: per-item randomness must come from
    /// [`Simulation::stream`] (keyed, order-independent), **never** from the
    /// shared `self.rng`, and the closure must not mutate shared state.
    pub fn par_map<T, R, F>(&self, items: &[T], workers: usize, f: F) -> Vec<R>
    where
        T: Sync,
        R: Send,
        F: Fn(usize, &T) -> R + Sync,
    {
        crate::jobs::par_map_deterministic(items, workers, f)
    }
}

/// `Simulation` is a [`crate::persistence::Snapshot`] so a save can wrap the clock/RNG payload and
/// cross-check the container header against the seed and tick it restored.
impl crate::persistence::Snapshot for Simulation {
    fn snapshot(&self, out: &mut Vec<u8>) {
        Simulation::snapshot(self, out);
    }

    fn restore(&mut self, bytes: &[u8]) -> Result<(), PersistenceError> {
        Simulation::restore(self, bytes)
    }

    /// The simulation's authoritative `(seed, tick)`, which the payload also
    /// carries. This activates [`crate::persistence::SaveFile::restore_into`]'s
    /// header check for saves of a bare simulation.
    fn header(&self) -> Option<(u64, u64)> {
        Some((self.seed, self.tick))
    }
}
