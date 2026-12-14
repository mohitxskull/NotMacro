//! The fixed-tick clock, its integer accumulator and the seeded simulation
//! state it advances.

use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;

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
    pub(super) rng: ChaCha20Rng,
    /// Leftover time in accumulator units: `nanoseconds * TICKS_PER_SECOND`.
    ///
    /// Always less than [`NANOS_PER_TICK_SCALED`] after a tick is consumed.
    pub(super) acc_ns: u64,
    /// Number of draws made through this simulation's RNG methods.
    ///
    /// Monotonic (wrapping) and observable through
    /// [`Simulation::rng_state_fingerprint`], so RNG consumption becomes part
    /// of the state checksum.
    pub(super) draws: u64,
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
}
