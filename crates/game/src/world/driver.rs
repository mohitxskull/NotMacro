//! Fixed-step tick driving and frame accumulation.

use super::*;

impl Game {
    // --- Frame / tick driving --------------------------------------------------

    /// Runs exactly one fixed tick of all gameplay systems.
    ///
    /// Prefer [`Game::advance`] in a frame loop; this is handy for tests and
    /// deterministic scripts. The tick counter is advanced by the same
    /// [`Simulation`] method the accumulator path uses, so manual stepping and
    /// frame-driven stepping cannot drift apart.
    ///
    /// Unlike the `advance*` family this never stops early: it always runs
    /// exactly one tick, even after the outcome has been decided, so scripts
    /// can keep inspecting a finished match.
    pub fn tick(&mut self) {
        self.sim.force_tick();
        self.tick_systems();
    }

    /// The terminal tick and the full-state checksum at it, once decided.
    ///
    /// Returns `Some((tick, checksum))` when [`Game::outcome`] is no longer
    /// [`GameOutcome::Ongoing`], and `None` while the match is running.
    ///
    /// The `advance*` family stops at the first terminal tick, so after
    /// driving a frame loop this is the exact tick the match ended on, together
    /// with a digest of the complete deterministic state there (the value
    /// [`Game::checksum`] returns at that tick). It is computed on demand from
    /// the current state: nothing extra is stored, so saves and checksums are
    /// unchanged. An explicit [`Game::tick`] can step past the boundary by
    /// design; read this before doing that if you need the terminal values.
    pub fn terminal_state(&self) -> Option<(u64, u64)> {
        if self.outcome == GameOutcome::Ongoing {
            return None;
        }
        Some((self.sim.tick, self.checksum()))
    }

    /// Advances the fixed clock by `dt_seconds` and runs all systems for each
    /// whole tick that became due. Returns the number of ticks run.
    ///
    /// The delta is clamped to [`notmacro_engine::prelude::FixedClock::MAX_FRAME_SECONDS`] to
    /// avoid a huge catch-up burst after a stall. Ticks run one at a time so
    /// every system observes its own tick counter regardless of how the frame
    /// time was batched.
    ///
    /// The frame stops at the first terminal tick (see
    /// [`Game::advance_with_after_tick`]), and a call on an already decided
    /// match is a no-op that returns `0` even if time is still buffered.
    pub fn advance(&mut self, dt_seconds: f64) -> u32 {
        self.advance_with(dt_seconds, |_| Vec::new())
    }

    /// Like [`Game::advance`], but queues the commands returned for each tick
    /// before running it. This is the playback path: the callback can feed a
    /// recorded command log back into a fresh game.
    ///
    /// Stops at the first terminal tick and no-ops on a decided match, exactly
    /// like [`Game::advance`].
    pub fn advance_with<F>(&mut self, dt_seconds: f64, commands_for_tick: F) -> u32
    where
        F: FnMut(u64) -> Vec<PlayerCommand>,
    {
        self.advance_with_after_tick(dt_seconds, commands_for_tick, |_| {})
    }

    /// Like [`Game::advance_with`], but also runs `after_tick` once per tick,
    /// after that tick's systems have completed.
    ///
    /// This is the per-tick boundary hook: a frame that runs `N` ticks calls
    /// `after_tick` exactly `N` times, in tick order, so callers can record one
    /// checksum per simulation tick instead of one per rendered frame. The game
    /// passed to the callback is the state at the end of the tick that just ran.
    ///
    /// # Terminal ticks
    ///
    /// The loop stops at the first tick whose systems decide the match: that
    /// tick runs, `after_tick` runs for it, and no further tick runs even if
    /// the accumulator still holds time. The terminal tick is therefore a
    /// property of the simulation, not of frame pacing: one big frame and many
    /// small frames covering the same time end in the same state. Any later
    /// call on the decided match is a no-op returning `0`, so leftover
    /// accumulator time can never run more systems.
    ///
    /// Use [`Game::terminal_state`] to read the terminal tick and its state
    /// digest. [`Game::tick`] is unaffected: an explicit single step still runs
    /// exactly one tick.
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
        // A decided match is frozen. Return before touching the accumulator so
        // buffered time from the frame that ended it cannot run another system.
        if self.outcome != GameOutcome::Ongoing {
            return 0;
        }
        let dt = dt_seconds.min(notmacro_engine::prelude::FixedClock::MAX_FRAME_SECONDS);
        self.sim.accumulate(dt);
        let mut ran = 0;
        while self.sim.consume_tick() {
            let tick = self.sim.tick;
            for command in commands_for_tick(tick) {
                self.input.inbox.schedule(tick, command);
            }
            self.tick_systems();
            after_tick(self);
            ran += 1;
            // The outcome is latched inside the tick. Stop here so the last
            // executed tick does not depend on how the frame time was batched.
            if self.outcome != GameOutcome::Ongoing {
                break;
            }
        }
        ran
    }
}

#[cfg(test)]
mod tests {
    use notmacro_engine::prelude::{EntityHandle as Entity, FixedClock, Health};

    use super::*;
    use crate::world::{Building, BuildingKind, PLAYER_TEAM};

    /// Destroys the player's HQ the way combat does: zero its health and let
    /// the next tick's cleanup remove it.
    fn destroy_player_hq(game: &mut Game) {
        let targets: Vec<Entity> = game
            .ecs()
            .query::<(Entity, &Building)>()
            .iter()
            .filter(|(_, building)| {
                building.team() == PLAYER_TEAM && building.kind() == BuildingKind::Hq
            })
            .map(|(entity, _)| entity)
            .collect();
        assert!(!targets.is_empty(), "the player has an HQ");
        for entity in targets {
            let max = game.ecs().get::<Health>(entity).expect("HQ health").max;
            *game.ecs_mut().get_mut::<Health>(entity).expect("HQ health") =
                Health { current: 0, max };
        }
    }

    /// A game four ticks in with the player's HQ destroyed, so the next tick
    /// decides the match (terminal tick 5).
    fn game_about_to_end() -> Game {
        let mut game = Game::new(0x0DEAD);
        for _ in 0..4 {
            game.tick();
        }
        destroy_player_hq(&mut game);
        assert_eq!(game.outcome(), GameOutcome::Ongoing);
        game
    }

    #[test]
    fn terminal_state_is_none_until_the_outcome_is_decided() {
        let mut game = Game::new(0x1234);
        assert_eq!(game.terminal_state(), None);
        game.tick();
        assert_eq!(game.terminal_state(), None, "still ongoing after a tick");
    }

    #[test]
    fn advance_stops_at_the_first_terminal_tick_for_any_frame_pacing() {
        // Same state and same requested total time, two pacings. The big delta
        // is clamped to one frame, so without the early stop it would run fewer
        // ticks than the small deltas - exactly the frame-pacing dependence
        // this fixes.
        let total = 0.5;

        let mut big = game_about_to_end();
        let mut big_ticks = Vec::new();
        let big_ran = big.advance_with_after_tick(
            total,
            |_| Vec::new(),
            |game| {
                big_ticks.push(game.sim().tick);
            },
        );

        let mut small = game_about_to_end();
        let mut small_ticks = Vec::new();
        let mut small_ran = 0;
        for _ in 0..30 {
            // 30 * 1/60 s = 0.5 s, the same requested time as `total`.
            small_ran += small.advance_with_after_tick(
                FixedClock::DT,
                |_| Vec::new(),
                |game| small_ticks.push(game.sim().tick),
            );
        }

        assert_eq!(big_ran, 1, "the big frame stops at the terminal tick");
        assert_eq!(small_ran, 1, "later small frames are no-ops");
        assert_eq!(
            big_ticks,
            vec![5],
            "after_tick runs once, for the terminal tick"
        );
        assert_eq!(
            small_ticks,
            vec![5],
            "after_tick runs once, for the terminal tick"
        );
        assert_eq!(
            big.terminal_state(),
            small.terminal_state(),
            "pacing must not change the terminal tick or its digest"
        );

        // An explicit five-tick reference reaches the same terminal state.
        let mut reference = Game::new(0x0DEAD);
        for _ in 0..4 {
            reference.tick();
        }
        destroy_player_hq(&mut reference);
        reference.tick();
        assert_eq!(reference.terminal_state(), big.terminal_state());
        assert_eq!(big.terminal_state().map(|(tick, _)| tick), Some(5));
    }

    #[test]
    fn advance_on_a_decided_match_is_a_no_op() {
        let mut game = game_about_to_end();
        assert_eq!(game.advance(0.5), 1, "the frame ends at the terminal tick");
        let terminal = game.terminal_state().expect("the match is decided");

        let mut after_tick_calls = 0;
        let mut command_calls = 0;
        let ran = game.advance_with_after_tick(
            1.0,
            |_| {
                command_calls += 1;
                Vec::new()
            },
            |_| after_tick_calls += 1,
        );

        assert_eq!(ran, 0, "a decided match runs no more ticks");
        assert_eq!(after_tick_calls, 0, "the per-tick hook does not run");
        assert_eq!(command_calls, 0, "the command feed does not run");
        assert_eq!(game.sim().tick, terminal.0, "the tick is unchanged");
        assert_eq!(game.checksum(), terminal.1, "the state digest is unchanged");
        assert_eq!(game.terminal_state(), Some(terminal));
    }

    #[test]
    fn explicit_tick_still_steps_past_a_decided_match() {
        let mut game = game_about_to_end();
        assert_eq!(game.advance(0.5), 1);
        assert_eq!(game.sim().tick, 5);
        game.tick();
        assert_eq!(game.sim().tick, 6, "tick() keeps its one-tick meaning");
        assert_eq!(game.outcome(), GameOutcome::PlayerLost);
    }
}
