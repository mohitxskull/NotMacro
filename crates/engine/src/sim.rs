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

use rand::{RngExt, SeedableRng};
use rand_chacha::ChaCha20Rng;

use crate::persistence::{codec, PersistenceError};
use crate::rng::Rng64;

/// Fixed simulation step: 60 ticks per simulated second.
///
/// `DT` is a clock constant only. Do not use it for gameplay arithmetic; use
/// the integer tick counter instead.
pub struct FixedClock;

impl FixedClock {
    /// Seconds per tick (1/60).
    pub const DT: f64 = 1.0 / 60.0;
    /// Ticks per simulated second.
    pub const TICKS_PER_SECOND: u64 = 60;
    /// Upper bound on how much time a single `advance` call may catch up.
    /// Prevents a "spiral of death" after a long stall and keeps tick counts
    /// identical for identical inputs.
    pub const MAX_FRAME_SECONDS: f64 = 0.25;
}

/// Nanoseconds in one second.
const NANOS_PER_SECOND: u64 = 1_000_000_000;

/// One tick expressed in accumulator units (`nanoseconds * TICKS_PER_SECOND`).
///
/// A tick is `1e9 / 60` nanoseconds; scaled by 60 that is exactly `1e9`, so a
/// tick is an exact integer in accumulator units.
const NANOS_PER_TICK_SCALED: u64 = NANOS_PER_SECOND;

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

/// Converts seconds to whole nanoseconds, rounding to nearest.
///
/// This conversion happens **once** per `accumulate` call. Repeated `f64`
/// accumulation (the previous scheme) is what this module removed: it drifted
/// and needed an epsilon to hide `1/60` representation error.
fn seconds_to_nanos(seconds: f64) -> u64 {
    if !seconds.is_finite() || seconds <= 0.0 {
        return 0;
    }
    // Rust's `as` cast saturates at `u64::MAX` for out-of-range floats.
    (seconds * NANOS_PER_SECOND as f64).round() as u64
}

/// The deterministic simulation clock and its seeded random source.
///
/// `Simulation` does not know about gameplay. Callers either use
/// [`Simulation::advance`] to drive a callback once per due tick, or use
/// [`Simulation::step_due_ticks`] to advance the clock and run their own
/// systems for the returned number of ticks (this is what `Game::advance`
/// does).
pub struct Simulation {
    /// Number of fixed ticks executed so far. Never resets except via
    /// [`Simulation::reset`].
    pub tick: u64,
    /// The seed this simulation was created with.
    pub seed: u64,
    /// Seeded, portable ChaCha20 RNG. All gameplay randomness must come here.
    ///
    /// Private on purpose: direct access would bypass the draw counter that
    /// feeds [`Simulation::rng_state_fingerprint`]. Use [`Simulation::next_u32`]
    /// or [`Simulation::random_range`] instead.
    rng: ChaCha20Rng,
    /// Leftover time in accumulator units: `nanoseconds * TICKS_PER_SECOND`.
    ///
    /// Always less than [`NANOS_PER_TICK_SCALED`] after a tick is consumed.
    acc_ns: u64,
    /// Number of draws made through this simulation's RNG methods.
    ///
    /// Monotonic (wrapping) and observable through
    /// [`Simulation::rng_state_fingerprint`], so RNG consumption becomes part
    /// of the state checksum.
    draws: u64,
}

impl Simulation {
    /// Creates a simulation whose RNG is derived deterministically from `seed`.
    pub fn new(seed: u64) -> Self {
        Self {
            tick: 0,
            seed,
            rng: Self::seeded_rng(seed),
            acc_ns: 0,
            draws: 0,
        }
    }

    /// Deterministicallyinitializes a ChaCha20 generator from a `u64` seed.
    ///
    /// This is the *only* sanctioned way to obtain randomness in the engine.
    pub fn seeded_rng(seed: u64) -> ChaCha20Rng {
        ChaCha20Rng::seed_from_u64(seed)
    }

    /// Restarts the clock from zero and reseeds the generator.
    pub fn reset(&mut self, seed: u64) {
        self.tick = 0;
        self.seed = seed;
        self.rng = Self::seeded_rng(seed);
        self.acc_ns = 0;
        self.draws = 0;
    }

    /// Leftover time buffered toward the next tick, in seconds.
    ///
    /// Convenience accessor only; the authoritative accumulator is integer.
    pub fn accumulator(&self) -> f64 {
        self.acc_ns as f64 / (FixedClock::TICKS_PER_SECOND as f64 * NANOS_PER_SECOND as f64)
    }

    /// Leftover time buffered toward the next tick, in nanoseconds.
    ///
    /// Exact integer view of the accumulator. Because the accumulator is stored
    /// as `nanoseconds * TICKS_PER_SECOND`, this divides by
    /// [`FixedClock::TICKS_PER_SECOND`] (truncating at most a sub-nanosecond
    /// remainder that can never amount to a tick).
    pub fn accumulator_nanos(&self) -> u64 {
        self.acc_ns / FixedClock::TICKS_PER_SECOND
    }

    /// Adds `dt_seconds` to the accumulator and returns how many ticks are due.
    ///
    /// No clamping happens here: `advance(1.0, ..)` always means exactly 60
    /// ticks. Frame loops should clamp their delta themselves (see
    /// [`FixedClock::MAX_FRAME_SECONDS`] and `Game::advance`).
    ///
    /// The delta is converted to nanoseconds **once** (rounding to nearest);
    /// the accumulator itself is integer. The accumulator is not consumed;
    /// call [`Simulation::consume_tick`].
    pub fn accumulate(&mut self, dt_seconds: f64) -> u32 {
        let nanos = seconds_to_nanos(dt_seconds);
        self.acc_ns = self
            .acc_ns
            .saturating_add(nanos.saturating_mul(FixedClock::TICKS_PER_SECOND));
        self.due_ticks()
    }

    /// Number of whole ticks currently buffered (without consuming them).
    fn due_ticks(&self) -> u32 {
        (self.acc_ns / NANOS_PER_TICK_SCALED).min(u32::MAX as u64) as u32
    }

    /// Consumes one fixed tick from the accumulator, advancing `tick`.
    ///
    /// Returns `false` (and changes nothing) when no whole tick is due.
    pub fn consume_tick(&mut self) -> bool {
        if self.acc_ns >= NANOS_PER_TICK_SCALED {
            self.acc_ns -= NANOS_PER_TICK_SCALED;
            self.advance_tick();
            true
        } else {
            false
        }
    }

    /// Advances exactly one tick for manual stepping, leaving the accumulator
    /// untouched.
    ///
    /// [`Simulation::consume_tick`] and manual callers (such as the game's
    /// `Game::tick`) both go through the private `advance_tick`, so the tick
    /// counter has a single increment site and the two paths cannot diverge.
    pub fn force_tick(&mut self) {
        self.advance_tick();
    }

    /// The single place the tick counter is incremented.
    fn advance_tick(&mut self) {
        self.tick = self.tick.wrapping_add(1);
    }

    /// Advances the clock by `dt_seconds` and returns the number of ticks run.
    ///
    /// This is a convenience wrapper around [`Simulation::accumulate`] and
    /// [`Simulation::consume_tick`]; no gameplay code runs here.
    pub fn step_due_ticks(&mut self, dt_seconds: f64) -> u32 {
        let _due = self.accumulate(dt_seconds);
        let mut ran = 0;
        while self.consume_tick() {
            ran += 1;
        }
        ran
    }

    /// Runs `step` exactly once for every whole tick contained in `dt_seconds`.
    ///
    /// The callback receives `&mut Self`, so it can draw from the seeded RNG
    /// and read `tick` while keeping all state owned by the caller.
    pub fn advance<F>(&mut self, dt_seconds: f64, mut step: F)
    where
        F: FnMut(&mut Self),
    {
        let due = self.step_due_ticks(dt_seconds);
        for _ in 0..due {
            step(self);
        }
    }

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
        codec::put_u64(out, self.tick);
        codec::put_u64(out, self.seed);
        codec::put_u128(out, self.rng.get_word_pos());
        codec::put_u64(out, self.draws);
        codec::put_u64(out, self.acc_ns);
    }

    /// Restores state written by [`Simulation::snapshot`].
    ///
    /// Nothing is changed if `bytes` is malformed or has trailing data.
    pub fn restore(&mut self, bytes: &[u8]) -> Result<(), PersistenceError> {
        let mut reader = codec::Reader::new(bytes);
        let tick = reader.read_u64()?;
        let seed = reader.read_u64()?;
        let word_pos = reader.read_u128()?;
        let draws = reader.read_u64()?;
        let acc_ns = reader.read_u64()?;
        if !reader.is_empty() {
            return Err(PersistenceError::TrailingBytes);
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

/// A staggered work cadence for spreading many entities across ticks.
///
/// Running every entity every tick makes per-tick cost grow linearly with the
/// entity count. Instead, give entity `e` a phase `e % period` and only run it
/// on ticks where `(tick + phase) % period == 0`. Every entity then runs
/// exactly once per `period` ticks, but each tick only handles roughly
/// `entity_count / period` of them, so per-tick cost stays constant as the
/// world grows. AI decisions, economy updates and pathfinding are typical
/// users.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cadence {
    /// Number of ticks in one full cycle. Zero is treated as one.
    pub period: u32,
}

impl Cadence {
    /// Creates a cadence with the given period (clamped to at least 1).
    pub fn new(period: u32) -> Self {
        Self {
            period: period.max(1),
        }
    }

    /// The tick offset assigned to `entity`, in `0..period`.
    pub fn phase(&self, entity: u64) -> u32 {
        (entity as u32) % self.period.max(1)
    }

    /// Whether `entity` is due on `tick`.
    ///
    /// Deterministic and independent of iteration order. The tick is folded
    /// modulo `2^32`, so it wraps after ~4 billion ticks; that wrap is itself
    /// deterministic and identical on every platform.
    pub fn is_due(&self, tick: u64, entity: u64) -> bool {
        let period = self.period.max(1);
        (tick as u32)
            .wrapping_add(self.phase(entity))
            .wrapping_rem(period)
            == 0
    }
}

/// A tiny deterministic FNV-1a accumulator used for state checksums.
///
/// It has no randomness and no platform-dependent iteration order, so two
/// identical simulation runs always produce the same digest.
#[derive(Clone, Copy, Debug, Default)]
pub struct StateHash(u64);

impl StateHash {
    /// Starts a new hash (FNV-1a offset basis).
    pub fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    /// Mixes a `u64` into the digest.
    pub fn add_u64(&mut self, value: u64) -> &mut Self {
        self.0 ^= value;
        self.0 = self.0.wrapping_mul(0x100_0000_01b3);
        self
    }

    /// Mixes a `u128` into the digest as two `u64` halves (low, then high).
    pub fn add_u128(&mut self, value: u128) -> &mut Self {
        self.add_u64(value as u64);
        self.add_u64((value >> 64) as u64)
    }

    /// Mixes an `i64` into the digest (via its bit pattern).
    pub fn add_i64(&mut self, value: i64) -> &mut Self {
        self.add_u64(value as u64)
    }

    /// Mixes an `i32` into the digest.
    pub fn add_i32(&mut self, value: i32) -> &mut Self {
        self.add_u64(value as u64)
    }

    /// Mixes a `u32` into the digest.
    pub fn add_u32(&mut self, value: u32) -> &mut Self {
        self.add_u64(value as u64)
    }

    /// Mixes a `u8` into the digest.
    pub fn add_u8(&mut self, value: u8) -> &mut Self {
        self.add_u64(value as u64)
    }

    /// Mixes a `bool` into the digest.
    pub fn add_bool(&mut self, value: bool) -> &mut Self {
        self.add_u8(u8::from(value))
    }

    /// Returns the final 64-bit digest.
    pub fn finish(self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_is_fixed_and_deterministic() {
        let mut a = Simulation::new(7);
        let mut b = Simulation::new(7);
        a.advance(1.0, |s| {
            s.random_range::<u32, _>(0..1_000_000);
        });
        b.advance(1.0, |s| {
            s.random_range::<u32, _>(0..1_000_000);
        });
        assert_eq!(a.tick, 60);
        assert_eq!(b.tick, 60);
        assert_eq!(a.accumulator(), b.accumulator());
        assert_eq!(a.next_u32(), b.next_u32());
    }

    #[test]
    fn one_second_is_exactly_sixty_ticks() {
        // No epsilon: the integer accumulator makes 1.0 s exactly 60 ticks.
        let mut sim = Simulation::new(1);
        assert_eq!(sim.step_due_ticks(1.0), 60);
        assert_eq!(sim.tick, 60);
        assert_eq!(sim.accumulator_nanos(), 0);

        // 0.25 s (the frame clamp) is exactly 15 ticks.
        assert_eq!(sim.step_due_ticks(0.25), 15);
        assert_eq!(sim.tick, 75);
    }

    #[test]
    fn sixty_small_steps_do_not_drift() {
        // 60 frames of 1/60 s must run exactly 60 ticks, not 59 or 61.
        let mut sim = Simulation::new(3);
        let mut ran = 0;
        for _ in 0..60 {
            ran += sim.step_due_ticks(1.0 / 60.0);
        }
        assert_eq!(ran, 60);
        assert_eq!(sim.tick, 60);
        // Each frame rounds to 16_666_667 ns, i.e. 20 accumulator units over a
        // tick; 60 frames leave far less than one tick behind.
        assert!(sim.accumulator_nanos() < 1000);
    }

    #[test]
    fn accumulator_is_exact_integer_arithmetic() {
        let mut sim = Simulation::new(5);
        assert_eq!(sim.accumulate(0.5), 30);
        // Nothing is consumed yet: the due count is stable and repeatable.
        assert_eq!(sim.accumulate(0.0), 30);
        for _ in 0..30 {
            assert!(sim.consume_tick());
        }
        assert!(!sim.consume_tick());
        assert_eq!(sim.tick, 30);
        assert_eq!(sim.accumulator_nanos(), 0);
        // Negative / non-finite deltas are ignored.
        assert_eq!(sim.accumulate(f64::NAN), 0);
        assert_eq!(sim.accumulate(-1.0), 0);
    }

    #[test]
    fn rng_fingerprint_tracks_consumption() {
        let mut a = Simulation::new(9);
        let mut b = Simulation::new(9);
        assert_eq!(a.rng_state_fingerprint(), b.rng_state_fingerprint());

        a.next_u32();
        assert_ne!(a.rng_state_fingerprint(), b.rng_state_fingerprint());
        assert_eq!(a.draws(), 1);

        b.next_u32();
        assert_eq!(a.rng_state_fingerprint(), b.rng_state_fingerprint());

        // A different tick or seed changes the fingerprint too.
        b.tick = 1;
        assert_ne!(a.rng_state_fingerprint(), b.rng_state_fingerprint());
        assert_ne!(
            Simulation::new(9).rng_state_fingerprint(),
            Simulation::new(10).rng_state_fingerprint()
        );

        // Reset clears the draw counter.
        a.reset(9);
        assert_eq!(a.draws(), 0);
    }

    #[test]
    fn rng_fingerprint_tracks_exact_stream_position_and_reproduces() {
        let mut a = Simulation::new(21);
        let mut b = Simulation::new(21);
        assert_eq!(a.rng_state_fingerprint(), b.rng_state_fingerprint());

        // A range draw goes through the counting method and moves the
        // fingerprint; replaying the same call reproduces it exactly.
        let first = a.random_range::<u32, _>(0..1_000);
        assert_ne!(a.rng_state_fingerprint(), b.rng_state_fingerprint());
        let second = b.random_range::<u32, _>(0..1_000);
        assert_eq!(first, second);
        assert_eq!(a.rng_state_fingerprint(), b.rng_state_fingerprint());

        // The exact stream position is part of the fingerprint, not just the
        // draw counter: same seed/tick/draws but a different word position must
        // fingerprint differently.
        let state = a.rng_state();
        let mut shifted = Simulation::new(21);
        shifted.restore_rng_state(&RngState {
            word_pos: state.word_pos + 1,
            ..state
        });
        assert_eq!(shifted.draws(), a.draws());
        assert_ne!(shifted.rng_state_fingerprint(), a.rng_state_fingerprint());

        // A full sequence from the same seed is reproducible.
        let mut x = Simulation::new(77);
        let mut y = Simulation::new(77);
        let xs: Vec<u32> = (0..16).map(|_| x.random_range(0..10_000)).collect();
        let ys: Vec<u32> = (0..16).map(|_| y.random_range(0..10_000)).collect();
        assert_eq!(xs, ys);
        assert_eq!(x.rng_state(), y.rng_state());
    }

    #[test]
    fn different_seeds_diverge() {
        let a = Simulation::new(1).next_u32();
        let mut sim = Simulation::new(2);
        assert_ne!(a, sim.next_u32());
    }

    #[test]
    fn simulation_stream_is_keyed_and_reproducible() {
        let mut sim = Simulation::new(11);

        let a = sim.stream(1, 2).next_u64();
        // Same key at the same tick reproduces exactly.
        assert_eq!(a, sim.stream(1, 2).next_u64());
        // A different system, entity or tick yields a different sequence.
        assert_ne!(a, sim.stream(2, 2).next_u64());
        assert_ne!(a, sim.stream(1, 3).next_u64());
        sim.tick = 1;
        assert_ne!(a, sim.stream(1, 2).next_u64());
        // The global RNG is untouched by keyed streams.
        let mut other = Simulation::new(11);
        assert_eq!(sim.next_u32(), other.next_u32());
    }

    #[test]
    fn rng_state_restore_replays_the_same_draws() {
        let mut sim = Simulation::new(42);
        for _ in 0..7 {
            sim.next_u32();
        }
        sim.advance(0.5, |s| {
            s.random_range::<u32, _>(0..1_000);
        });

        let state = sim.rng_state();
        let expected: Vec<u32> = (0..8).map(|_| sim.next_u32()).collect();

        // Move the generator and clock far away, then restore.
        for _ in 0..13 {
            sim.next_u32();
        }
        sim.advance(1.0, |s| {
            s.random_range::<u32, _>(0..1_000);
        });
        assert_ne!(sim.rng_state().word_pos, state.word_pos);

        sim.restore_rng_state(&state);
        assert_eq!(sim.rng_state(), state);
        assert_eq!(sim.draws(), state.draws);
        let actual: Vec<u32> = (0..8).map(|_| sim.next_u32()).collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn simulation_snapshot_round_trip_is_exact() {
        let mut sim = Simulation::new(0xDEAD_BEEF);
        sim.step_due_ticks(0.25);
        for _ in 0..5 {
            sim.next_u32();
        }

        let mut bytes = Vec::new();
        sim.snapshot(&mut bytes);
        let expected_state = sim.rng_state();
        let expected_next: Vec<u32> = (0..6).map(|_| sim.next_u32()).collect();

        // Diverge in every dimension the snapshot covers.
        sim.step_due_ticks(1.0);
        for _ in 0..9 {
            sim.next_u32();
        }

        sim.restore(&bytes).expect("valid simulation snapshot");
        assert_eq!(sim.rng_state(), expected_state);
        assert_eq!(sim.accumulator_nanos(), 0);
        let actual: Vec<u32> = (0..6).map(|_| sim.next_u32()).collect();
        assert_eq!(actual, expected_next);

        // Malformed or trailing input is rejected without changing state.
        let before = sim.rng_state();
        assert!(sim.restore(&bytes[..bytes.len() - 1]).is_err());
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert_eq!(sim.restore(&trailing), Err(PersistenceError::TrailingBytes));
        assert_eq!(sim.rng_state(), before);
    }

    #[test]
    fn cadence_covers_each_entity_once_per_period() {
        let cadence = Cadence::new(7);
        for entity in 0..50u64 {
            let due = (0..7u64).filter(|&t| cadence.is_due(t, entity)).count();
            assert_eq!(due, 1, "entity {entity} should run exactly once per period");
        }
    }

    #[test]
    fn cadence_spreads_entities_across_ticks() {
        let cadence = Cadence::new(7);
        for tick in 0..7u64 {
            let due = (0..7u64).filter(|&e| cadence.is_due(tick, e)).count();
            assert_eq!(due, 1, "tick {tick} should handle one entity of each phase");
        }
    }

    #[test]
    fn cadence_is_deterministic_and_phased() {
        let cadence = Cadence::new(5);
        assert_eq!(cadence.phase(0), 0);
        assert_eq!(cadence.phase(6), 1);
        assert_eq!(cadence.phase(6), cadence.phase(11));
        for entity in 0..100u64 {
            assert_eq!(cadence.is_due(3, entity), Cadence::new(5).is_due(3, entity));
        }
        // Ticks beyond the u32 range still work (deterministic wrap).
        let _ = cadence.is_due(u64::MAX, 9);
        // A zero period degrades to "every tick" instead of dividing by zero.
        let every = Cadence { period: 0 };
        assert!(every.is_due(0, 0));
        assert!(every.is_due(123, 456));
    }
}
