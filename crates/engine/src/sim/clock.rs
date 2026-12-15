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
    /// Upper bound on how much time a single [`Simulation::advance`] or
    /// [`Simulation::step_due_ticks`] call may catch up.
    ///
    /// Applied by those two methods, which clamp their delta to this value
    /// before accumulating. [`Simulation::accumulate`] itself does not clamp:
    /// it is the raw primitive. The bound prevents a "spiral of death" after a
    /// long stall and keeps tick counts identical for identical inputs.
    pub const MAX_FRAME_SECONDS: f64 = 0.25;
}

/// Nanoseconds in one second.
const NANOS_PER_SECOND: u64 = 1_000_000_000;

/// One tick expressed in accumulator units (`nanoseconds * TICKS_PER_SECOND`).
///
/// A tick is `1e9 / 60` nanoseconds; scaled by 60 that is exactly `1e9`, so a
/// tick is an exact integer in accumulator units.
const NANOS_PER_TICK_SCALED: u64 = NANOS_PER_SECOND;

/// Largest accumulator value a well-behaved run can hold.
///
/// One clamped frame is exactly 15 ticks (`0.25 s * 60`), and at most one
/// sub-tick remainder can be left over from earlier frames, so a healthy
/// accumulator is always below 16 ticks. Larger values can only come from
/// calling [`Simulation::accumulate`] with an enormous delta or from a
/// corrupted snapshot; [`Simulation::restore`] rejects them so a damaged save
/// cannot stall the clock for billions of ticks.
pub(crate) const MAX_ACCUMULATOR_NS: u64 = 16 * NANOS_PER_TICK_SCALED;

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
/// systems for the returned number of ticks.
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

    /// Deterministically initializes a ChaCha20 generator from a `u64` seed.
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

    /// Presentation interpolation fraction, in `[0, 1]`.
    ///
    /// This is `accumulator / tick_length`: how far the clock has advanced
    /// toward the next fixed tick. A renderer can draw
    /// `previous * (1 - alpha) + current * alpha` to hide the fixed-step
    /// staircase on high-refresh displays (144 Hz) while the simulation keeps
    /// running in whole ticks.
    ///
    /// **Presentation only.** The value comes from wall-clock time, so it must
    /// never be written into simulation state, consumed by the RNG, or folded
    /// into a state checksum. The integer tick counter is the simulation's only
    /// source of truth; the same tick sequence produces the same state for any
    /// alpha. Returns `1.0` when a whole tick is pending (accumulated but not
    /// consumed), and `0.0` for a NaN-free empty accumulator.
    pub fn interpolation_alpha(&self) -> f32 {
        let fraction = self.acc_ns as f64 / NANOS_PER_TICK_SCALED as f64;
        fraction.clamp(0.0, 1.0) as f32
    }

    /// Adds `dt_seconds` to the accumulator and returns how many ticks are due.
    ///
    /// No clamping happens here: `accumulate(1.0)` means exactly 60 due ticks.
    /// [`Simulation::advance`] and [`Simulation::step_due_ticks`] clamp to
    /// [`FixedClock::MAX_FRAME_SECONDS`]; call those unless you are driving
    /// [`Simulation::consume_tick`] yourself.
    ///
    /// The delta is converted to nanoseconds **once** (rounding to nearest);
    /// the accumulator itself is integer. The accumulator is not consumed;
    /// call [`Simulation::consume_tick`]. The due count is a `u64`, matching
    /// the `u64` tick counter, so it cannot overflow the accumulator's range.
    pub fn accumulate(&mut self, dt_seconds: f64) -> u64 {
        let nanos = seconds_to_nanos(dt_seconds);
        self.acc_ns = self
            .acc_ns
            .saturating_add(nanos.saturating_mul(FixedClock::TICKS_PER_SECOND));
        self.due_ticks()
    }

    /// Number of whole ticks currently buffered (without consuming them).
    fn due_ticks(&self) -> u64 {
        self.acc_ns / NANOS_PER_TICK_SCALED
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
    /// [`Simulation::consume_tick`] and manual callers both go through the
    /// private `advance_tick`, so the tick counter has a single increment site
    /// and the two paths cannot diverge.
    pub fn force_tick(&mut self) {
        self.advance_tick();
    }

    /// The single place the tick counter is incremented.
    fn advance_tick(&mut self) {
        self.tick = self.tick.wrapping_add(1);
    }

    /// Advances the clock by `dt_seconds` and returns the number of ticks run.
    ///
    /// The delta is clamped to [`FixedClock::MAX_FRAME_SECONDS`] first, so a
    /// stalled frame can never produce an unbounded catch-up burst. The count
    /// is a `u64`, the same width as the tick counter, so it cannot overflow.
    ///
    /// This is a convenience wrapper around [`Simulation::accumulate`] and
    /// [`Simulation::consume_tick`]; no gameplay code runs here.
    pub fn step_due_ticks(&mut self, dt_seconds: f64) -> u64 {
        // `f64::min` returns the other operand for NaN, so handle it first:
        // a NaN delta must stay "no time" rather than becoming a full frame.
        let clamped = if dt_seconds.is_nan() {
            0.0
        } else {
            dt_seconds.min(FixedClock::MAX_FRAME_SECONDS)
        };
        let _due = self.accumulate(clamped);
        let mut ran = 0u64;
        while self.consume_tick() {
            ran += 1;
        }
        ran
    }

    /// Runs `step` exactly once for every whole tick contained in `dt_seconds`.
    ///
    /// `dt_seconds` is clamped to [`FixedClock::MAX_FRAME_SECONDS`] (see
    /// [`Simulation::step_due_ticks`]). The callback receives `&mut Self`, so it
    /// can draw from the seeded RNG and read `tick` while keeping all state
    /// owned by the caller.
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
