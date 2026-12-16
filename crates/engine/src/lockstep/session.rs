//! The rollback session: prediction, state ring and re-simulation.

use std::collections::BTreeMap;

use crate::persistence::Snapshot;

use super::{
    FrameInputs, InputBuffer, LockstepError, LockstepResult, Message, PlayerId, StateRing,
    Transport,
};

/// A game world that the lockstep session can step, snapshot and checksum.
///
/// `Snapshot` is the engine's persistence primitive: `snapshot` appends the
/// complete world state (including any [`Simulation`](crate::sim::Simulation)
/// state via its own `snapshot`) and `restore` must reproduce it exactly.
/// [`SessionState::step`] must be deterministic for a given `(tick, inputs)`.
pub trait SessionState: Snapshot {
    /// Advances the world by one tick with the resolved inputs.
    fn step(&mut self, tick: u64, inputs: &FrameInputs);

    /// Stable checksum of the complete world state.
    ///
    /// Use [`StateHash`](crate::sim::StateHash) or any other deterministic
    /// digest; it is compared across peers and across rollbacks.
    fn checksum(&self) -> u64;
}

/// Settings for one [`RollbackSession`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionConfig {
    players: Vec<PlayerId>,
    local_player: PlayerId,
    ring_capacity: usize,
    max_prediction: u64,
}

impl SessionConfig {
    /// Creates a configuration for `local` among `players`.
    ///
    /// Defaults: 120 stored states, unlimited prediction.
    pub fn new(local: PlayerId, players: impl IntoIterator<Item = PlayerId>) -> Self {
        let mut players: Vec<PlayerId> = players.into_iter().collect();
        players.sort_unstable();
        players.dedup();
        Self {
            players,
            local_player: local,
            ring_capacity: 120,
            max_prediction: u64::MAX,
        }
    }

    /// Sets how many pre-tick states the rollback ring keeps.
    pub fn with_ring_capacity(mut self, capacity: usize) -> Self {
        self.ring_capacity = capacity;
        self
    }

    /// Sets how far the session may simulate past the confirmed tick.
    ///
    /// `0` disables prediction; the default is unlimited.
    pub fn with_max_prediction(mut self, ticks: u64) -> Self {
        self.max_prediction = ticks;
        self
    }

    /// The configured players, sorted ascending.
    pub fn players(&self) -> &[PlayerId] {
        &self.players
    }

    /// The local player.
    pub fn local_player(&self) -> PlayerId {
        self.local_player
    }

    /// Number of stored states.
    pub fn ring_capacity(&self) -> usize {
        self.ring_capacity
    }

    /// Maximum prediction distance in ticks.
    pub fn max_prediction(&self) -> u64 {
        self.max_prediction
    }
}

/// A deterministic lockstep/rollback session around one world state.
///
/// The session simulates ahead with predicted inputs, keeps a ring of
/// pre-tick snapshots, and when late inputs arrive it restores the oldest
/// affected snapshot and re-simulates to the current tick. Because the world is
/// deterministic, re-simulation reproduces the same checksums for ticks whose
/// inputs were already final.
pub struct RollbackSession<S: SessionState> {
    state: S,
    config: SessionConfig,
    inputs: InputBuffer,
    ring: StateRing,
    checksums: BTreeMap<u64, u64>,
    current_tick: u64,
    confirmed_tick: u64,
    rollbacks: u64,
}

impl<S: SessionState> RollbackSession<S> {
    /// Creates a session starting at tick zero.
    pub fn new(state: S, config: SessionConfig) -> LockstepResult<Self> {
        if config.ring_capacity == 0 {
            return Err(LockstepError::InvalidConfig(
                "ring capacity must be non-zero",
            ));
        }
        let inputs = InputBuffer::new(config.local_player, config.players.iter().copied())?;
        let confirmed_tick = inputs.confirmed_tick();
        Ok(Self {
            state,
            ring: StateRing::new(config.ring_capacity),
            inputs,
            config,
            checksums: BTreeMap::new(),
            current_tick: 0,
            confirmed_tick,
            rollbacks: 0,
        })
    }

    /// The world state after every simulated tick.
    pub fn state(&self) -> &S {
        &self.state
    }

    /// The session configuration.
    pub fn config(&self) -> &SessionConfig {
        &self.config
    }

    /// The local player.
    pub fn local_player(&self) -> PlayerId {
        self.config.local_player
    }

    /// Next tick to simulate.
    pub fn current_tick(&self) -> u64 {
        self.current_tick
    }

    /// First tick that is not fully confirmed.
    pub fn confirmed_tick(&self) -> u64 {
        self.confirmed_tick
    }

    /// Number of rollbacks performed so far.
    pub fn rollbacks(&self) -> u64 {
        self.rollbacks
    }

    /// Checksum of the current state.
    pub fn checksum(&self) -> u64 {
        self.state.checksum()
    }

    /// Recorded checksum for a simulated tick.
    pub fn checksum_at(&self, tick: u64) -> Option<u64> {
        self.checksums.get(&tick).copied()
    }

    /// Oldest tick still stored for rollback.
    pub fn oldest_snapshot(&self) -> Option<u64> {
        self.ring.oldest_tick()
    }

    /// Stores the local player's input for `tick`.
    ///
    /// Local input must be supplied before the tick is simulated; re-submitting
    /// the same payload is idempotent.
    pub fn submit_local(&mut self, tick: u64, payload: impl Into<Vec<u8>>) -> LockstepResult<()> {
        if tick < self.current_tick {
            return Err(LockstepError::StaleInput { tick });
        }
        self.inputs.submit_local(tick, payload)
    }

    /// Stores the local player's input for the next tick to simulate.
    pub fn submit_local_next(&mut self, payload: impl Into<Vec<u8>>) -> LockstepResult<()> {
        self.submit_local(self.current_tick, payload)
    }

    /// Stores a remote player's input, rolling back if it finalises a tick that
    /// was already simulated under prediction.
    pub fn submit_remote(
        &mut self,
        tick: u64,
        player: PlayerId,
        payload: impl Into<Vec<u8>>,
    ) -> LockstepResult<()> {
        let confirmed_before = self.confirmed_tick;
        self.inputs.submit_remote(tick, player, payload)?;
        let confirmed_now = self.inputs.confirmed_tick();
        if confirmed_now > confirmed_before {
            if confirmed_before < self.current_tick {
                match self.rollback_to(confirmed_before, confirmed_before) {
                    Ok(()) => {}
                    Err(error) => {
                        if matches!(&error, LockstepError::RollbackTooFar { .. }) {
                            // The confirmed tick fell behind the state ring, so
                            // that region can never be re-simulated. Adopt the
                            // new confirmed timeline instead of retrying the
                            // same impossible rollback on every later input.
                            self.confirmed_tick = confirmed_now;
                            self.prune_history();
                        }
                        return Err(error);
                    }
                }
            }
            self.confirmed_tick = confirmed_now;
            self.prune_history();
        }
        Ok(())
    }

    /// Simulates one tick ahead of the confirmed timeline.
    ///
    /// Returns the simulated tick. Fails with
    /// [`LockstepError::PredictionLimit`] when the configured prediction window
    /// is exhausted.
    pub fn advance(&mut self) -> LockstepResult<u64> {
        let limit = self
            .confirmed_tick
            .saturating_add(self.config.max_prediction);
        if self.current_tick >= limit {
            return Err(LockstepError::PredictionLimit {
                tick: self.current_tick,
                confirmed: self.confirmed_tick,
            });
        }
        let tick = self.current_tick;
        self.simulate_one(u64::MAX)?;
        self.prune_history();
        Ok(tick)
    }

    /// Applies one transport message.
    pub fn apply_message(&mut self, message: Message) -> LockstepResult<()> {
        match message {
            Message::Input {
                tick,
                player,
                payload,
            } => self.submit_remote(tick, player, payload),
            Message::Checksum { tick, checksum } => self.verify_checksum(tick, checksum),
        }
    }

    /// Drains every queued message from `transport` into this session.
    ///
    /// Returns how many messages were applied.
    pub fn consume_transport(&mut self, transport: &mut impl Transport) -> LockstepResult<usize> {
        let mut applied = 0;
        while let Some((_from, message)) = transport.receive() {
            self.apply_message(message)?;
            applied += 1;
        }
        Ok(applied)
    }

    /// Compares `expected` against the recorded checksum for `tick`.
    pub fn verify_checksum(&self, tick: u64, expected: u64) -> LockstepResult<()> {
        let actual = self
            .checksum_at(tick)
            .ok_or(LockstepError::MissingChecksum { tick })?;
        if actual != expected {
            return Err(LockstepError::ChecksumMismatch {
                tick,
                expected,
                actual,
            });
        }
        Ok(())
    }

    /// Restores the snapshot at `tick` and re-simulates to where the session
    /// was, verifying that ticks below `verify_below` did not change.
    fn rollback_to(&mut self, tick: u64, verify_below: u64) -> LockstepResult<()> {
        let target = self.current_tick;
        let Some(state) = self.ring.get(tick).map(ToOwned::to_owned) else {
            return Err(LockstepError::RollbackTooFar {
                tick,
                oldest: self.ring.oldest_tick().unwrap_or(tick),
            });
        };
        // Restore before dropping any stored state: a failed restore must leave
        // the ring intact so the rollback can be retried.
        self.state.restore(&state)?;
        let _ = self.ring.truncate_from(tick);
        self.current_tick = tick;
        self.rollbacks = self.rollbacks.wrapping_add(1);
        while self.current_tick < target {
            self.simulate_one(verify_below)?;
        }
        Ok(())
    }

    /// Simulates the current tick, pushing its pre-state first.
    fn simulate_one(&mut self, verify_below: u64) -> LockstepResult<()> {
        let tick = self.current_tick;
        let mut snapshot = Vec::new();
        self.state.snapshot(&mut snapshot);
        self.ring.push(tick, snapshot)?;

        let inputs = self.inputs.inputs_for(tick);
        self.state.step(tick, &inputs);
        let checksum = self.state.checksum();

        if tick < verify_below {
            if let Some(&expected) = self.checksums.get(&tick) {
                if expected != checksum {
                    // Leave the world at the tick that failed instead of at a
                    // half-advanced tick, so the caller can inspect it.
                    if let Some(bytes) = self.ring.get(tick).map(ToOwned::to_owned) {
                        let _ = self.state.restore(&bytes);
                    }
                    return Err(LockstepError::ChecksumMismatch {
                        tick,
                        expected,
                        actual: checksum,
                    });
                }
            }
        }

        self.checksums.insert(tick, checksum);
        self.current_tick = tick.saturating_add(1);
        Ok(())
    }

    fn prune_history(&mut self) {
        let oldest = self.ring.oldest_tick().unwrap_or(self.current_tick);
        let limit = oldest.min(self.inputs.confirmed_tick());
        self.inputs.prune_before(limit);
        // Checksums below the ring's oldest tick can never be verified or
        // rolled back to again, so keeping them would grow the map for the
        // whole session.
        if let Some(oldest) = self.ring.oldest_tick() {
            self.checksums = self.checksums.split_off(&oldest);
        }
    }
}
