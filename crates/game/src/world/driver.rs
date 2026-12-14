//! Fixed-step tick driving and frame accumulation.

use super::*;

impl Game {
    /// Starts a tick: runs the command phase and then the systems.
    fn run_tick(&mut self) {
        self.tick_systems();
    }

    // --- Frame / tick driving --------------------------------------------------

    /// Runs exactly one fixed tick of all gameplay systems.
    ///
    /// Prefer [`Game::advance`] in a frame loop; this is handy for tests and
    /// deterministic scripts. The tick counter is advanced by the same
    /// [`Simulation`] method the accumulator path uses, so manual stepping and
    /// frame-driven stepping cannot drift apart.
    pub fn tick(&mut self) {
        self.sim.force_tick();
        self.run_tick();
    }

    /// Advances the fixed clock by `dt_seconds` and runs all systems for each
    /// whole tick that became due. Returns the number of ticks run.
    ///
    /// The delta is clamped to [`notmacro_engine::prelude::FixedClock::MAX_FRAME_SECONDS`] to
    /// avoid a huge catch-up burst after a stall. Ticks run one at a time so
    /// every system observes its own tick counter regardless of how the frame
    /// time was batched.
    pub fn advance(&mut self, dt_seconds: f64) -> u32 {
        self.advance_with(dt_seconds, |_| Vec::new())
    }

    /// Like [`Game::advance`], but queues the commands returned for each tick
    /// before running it. This is the playback path: the callback can feed a
    /// recorded command log back into a fresh game.
    pub fn advance_with<F>(&mut self, dt_seconds: f64, commands_for_tick: F) -> u32
    where
        F: FnMut(u64) -> Vec<PlayerCommand>,
    {
        self.advance_with_after_tick(dt_seconds, commands_for_tick, |_| {})
    }

    /// Like [`Game::advance_with`], but also runs `after_tick` once per tick,
    /// after that tick's systems have completed.
    ///
    /// This is the per-tick boundary hook: a frame that advances `N` ticks calls
    /// `after_tick` exactly `N` times, in tick order, so callers can record one
    /// checksum per simulation tick instead of one per rendered frame. The game
    /// passed to the callback is the state at the end of the tick that just ran.
    pub fn advance_with_after_tick<F, G>(
        &mut self,
        dt_seconds: f64,
        mut commands_for_tick: F,
        mut after_tick: G,
    ) -> u32
    where
        F: FnMut(u64) -> Vec<PlayerCommand>,
        G: FnMut(&Self),
    {
        let dt = dt_seconds.min(notmacro_engine::prelude::FixedClock::MAX_FRAME_SECONDS);
        self.sim.accumulate(dt);
        let mut ran = 0;
        while self.sim.consume_tick() {
            let tick = self.sim.tick;
            for command in commands_for_tick(tick) {
                self.input.inbox.schedule(tick, command);
            }
            self.run_tick();
            after_tick(self);
            ran += 1;
        }
        ran
    }
}
