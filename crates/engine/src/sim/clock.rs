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

/// Inclusive cap on the clock accumulator.
///
/// [`Simulation::accumulate`] saturates at this value and
/// [`Simulation::restore`] accepts it, rejecting only larger values: the cap is
/// reachable through the public API. It is one below `u64::MAX`, so an
/// all-ones payload (the natural result of corruption) is distinguishable
/// from every state the public API can produce. A healthy, drained clock is
/// below one tick, far below the cap; a huge accumulator is harmless because
/// [`Simulation::step_due_ticks`] drains at most one frame per call.
pub(crate) const MAX_ACCUMULATOR_NS: u64 = u64::MAX - 1;

/// Whole ticks a single [`Simulation::advance`] or
/// [`Simulation::step_due_ticks`] call may run.
///
/// One clamped frame is `0.25 s * 60` = 15 ticks. Capping the *total* drained
/// per call (not only the new delta) also bounds a large accumulator left by a
/// raw [`Simulation::accumulate`] or a restored snapshot: it drains over later
/// calls instead of stalling one frame for billions of ticks.
const MAX_TICKS_PER_CALL: u64 = 15;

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
    /// Below one tick once the clock has caught up; a raw
    /// [`Simulation::accumulate`] call may leave more buffered.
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
    /// No frame clamping happens here: `accumulate(1.0)` means exactly 60 due
    /// ticks. [`Simulation::advance`] and [`Simulation::step_due_ticks`] clamp
    /// to [`FixedClock::MAX_FRAME_SECONDS`]; call those unless you are driving
    /// [`Simulation::consume_tick`] yourself.
    ///
    /// The delta is converted to nanoseconds **once** (rounding to nearest);
    /// the accumulator itself is integer. It saturates at
    /// [`MAX_ACCUMULATOR_NS`] (a representational cap shared with
    /// [`Simulation::restore`], not a frame clamp). The accumulator is not
    /// consumed; call [`Simulation::consume_tick`]. The due count is a `u64`,
    /// matching the `u64` tick counter.
    pub fn accumulate(&mut self, dt_seconds: f64) -> u64 {
        let nanos = seconds_to_nanos(dt_seconds);
        let added = nanos.saturating_mul(FixedClock::TICKS_PER_SECOND);
        self.acc_ns = self.acc_ns.saturating_add(added).min(MAX_ACCUMULATOR_NS);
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
    /// The delta is clamped to [`FixedClock::MAX_FRAME_SECONDS`] and at most
    /// one frame's worth of ticks ([`MAX_TICKS_PER_CALL`]) is drained, so
    /// neither a stalled frame nor a pre-existing backlog can produce an
    /// unbounded catch-up burst. A `NaN` delta adds no time and drains nothing.
    /// The count is a `u64`, the same width as the tick counter, so it cannot
    /// overflow.
    ///
    /// This is a convenience wrapper around [`Simulation::accumulate`] and
    /// [`Simulation::consume_tick`]; no gameplay code runs here.
    pub fn step_due_ticks(&mut self, dt_seconds: f64) -> u64 {
        if dt_seconds.is_nan() {
            // A NaN frame is "no time": neither accumulate it (a NaN delta is
            // ignored anyway) nor drain a pre-existing accumulator.
            return 0;
        }
        self.accumulate(dt_seconds.clamp(0.0, FixedClock::MAX_FRAME_SECONDS));
        self.drain_ticks(|_| {})
    }

    /// Consumes at most [`MAX_TICKS_PER_CALL`] whole ticks, calling `step`
    /// after each one advanced the tick counter.
    fn drain_ticks<F: FnMut(&mut Self)>(&mut self, mut step: F) -> u64 {
        let mut ran = 0u64;
        while ran < MAX_TICKS_PER_CALL && self.consume_tick() {
            step(self);
            ran += 1;
        }
        ran
    }

    /// Runs `step` exactly once for every tick drained by `dt_seconds`.
    ///
    /// `dt_seconds` is clamped and drained exactly like
    /// [`Simulation::step_due_ticks`]. The callback runs between ticks, with
    /// the tick counter already advanced for the tick it is stepping, so
    /// reading `self.tick` inside it observes that tick (and keyed
    /// [`Simulation::stream`] draws differ per tick) rather than the value
    /// after the whole batch.
    pub fn advance<F>(&mut self, dt_seconds: f64, step: F)
    where
        F: FnMut(&mut Self),
    {
        if dt_seconds.is_nan() {
            return;
        }
        self.accumulate(dt_seconds.clamp(0.0, FixedClock::MAX_FRAME_SECONDS));
        self.drain_ticks(step);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advance_callback_sees_the_tick_it_is_stepping() {
        let mut sim = Simulation::new(9);
        let mut seen = Vec::new();
        let mut streams = Vec::new();
        sim.advance(FixedClock::MAX_FRAME_SECONDS, |s| {
            seen.push(s.tick);
            streams.push(s.stream(1, 2).next_u64());
        });
        assert_eq!(seen, (1..=MAX_TICKS_PER_CALL).collect::<Vec<_>>());
        let mut unique = streams.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(
            unique.len(),
            streams.len(),
            "keyed streams differ per stepped tick"
        );
    }

    #[test]
    fn one_call_drains_at_most_one_frame_of_a_backlog() {
        let mut sim = Simulation::new(1);
        assert_eq!(sim.accumulate(1.0), 60);
        assert_eq!(sim.step_due_ticks(0.0), MAX_TICKS_PER_CALL);
        assert_eq!(sim.tick, MAX_TICKS_PER_CALL);
        assert_eq!(
            sim.due_ticks(),
            60 - MAX_TICKS_PER_CALL,
            "the rest of the backlog stays buffered for later calls"
        );
    }

    #[test]
    fn nan_delta_neither_adds_time_nor_drains_a_backlog() {
        let mut sim = Simulation::new(1);
        assert_eq!(sim.accumulate(1.0), 60);
        assert_eq!(sim.step_due_ticks(f64::NAN), 0);
        assert_eq!(sim.tick, 0);
        assert_eq!(sim.due_ticks(), 60, "the pre-existing backlog is untouched");

        let mut calls = 0;
        sim.advance(f64::NAN, |_| calls += 1);
        assert_eq!(calls, 0);
        assert_eq!(sim.tick, 0);
    }

    #[test]
    fn snapshot_round_trips_every_public_accumulator() {
        let mut sim = Simulation::new(3);
        // The raw primitive can buffer far more than one frame; that is still
        // a state produced by the public API, so restore must accept it.
        assert_eq!(sim.accumulate(1.0), 60);
        let mut bytes = Vec::new();
        sim.snapshot(&mut bytes);
        let mut restored = Simulation::new(0);
        restored.restore(&bytes).expect("accumulator round-trips");
        assert_eq!(restored.acc_ns, sim.acc_ns);

        // Saturation is the same cap restore enforces, so even the extreme
        // public state round-trips while u64::MAX (corruption) is rejected.
        let mut saturated = Simulation::new(1);
        saturated.accumulate(f64::MAX);
        assert_eq!(saturated.acc_ns, MAX_ACCUMULATOR_NS);
        let mut bytes = Vec::new();
        saturated.snapshot(&mut bytes);
        let mut restored = Simulation::new(0);
        restored
            .restore(&bytes)
            .expect("saturated state round-trips");
        assert_eq!(restored.acc_ns, MAX_ACCUMULATOR_NS);
        let tail = bytes.len() - 8;
        bytes[tail..].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(Simulation::new(0).restore(&bytes).is_err());
    }
}
