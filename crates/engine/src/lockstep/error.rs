//! Errors returned by the lockstep/rollback session layer.

use crate::persistence::PersistenceError;

use super::PlayerId;

/// Everything that can fail while configuring or driving a lockstep session.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum LockstepError {
    /// A session needs at least one player.
    #[error("a lockstep session needs at least one player")]
    NoPlayers,
    /// The same player id was listed twice.
    #[error("player {0:?} is listed more than once")]
    DuplicatePlayer(PlayerId),
    /// The local player is not part of the player list.
    #[error("local player {0:?} is not in the player list")]
    UnknownLocalPlayer(PlayerId),
    /// An input or message named a player the session does not know.
    #[error("unknown player {0:?}")]
    UnknownPlayer(PlayerId),
    /// A remote input was submitted for the local player.
    #[error("remote input submitted for the local player")]
    RemoteInputForLocal,
    /// Input arrived for a tick that is already final.
    #[error("input for tick {tick} arrived after the tick was confirmed")]
    StaleInput {
        /// Tick the late input was for.
        tick: u64,
    },
    /// Input arrived for a tick too far past the confirmed timeline.
    #[error("input for tick {tick} is beyond the horizon (highest accepted tick is {horizon})")]
    InputTooFar {
        /// Tick of the rejected input.
        tick: u64,
        /// Highest tick that would have been accepted.
        horizon: u64,
    },
    /// Two different payloads were submitted for the same `(tick, player)`.
    #[error("conflicting input for tick {tick}, player {player:?}")]
    ConflictingInput {
        /// Tick of the conflicting input.
        tick: u64,
        /// Player of the conflicting input.
        player: PlayerId,
    },
    /// A rollback was requested for a tick older than the state ring.
    #[error("cannot roll back to tick {tick}: the oldest stored state is {oldest}")]
    RollbackTooFar {
        /// Requested rollback tick.
        tick: u64,
        /// Oldest tick still stored in the ring.
        oldest: u64,
    },
    /// The state ring received snapshots out of order.
    #[error("state ring expected tick {expected}, got {got}")]
    RingOutOfOrder {
        /// Next tick the ring expected.
        expected: u64,
        /// Tick that was pushed.
        got: u64,
    },
    /// The prediction window would be exceeded by another tick.
    #[error("prediction window exceeded at tick {tick} (confirmed through {confirmed})")]
    PredictionLimit {
        /// Tick that could not be simulated.
        tick: u64,
        /// Highest contiguous confirmed tick.
        confirmed: u64,
    },
    /// A checksum was requested for a tick that has not been simulated.
    #[error("no checksum recorded for tick {tick}")]
    MissingChecksum {
        /// Tick without a recorded checksum.
        tick: u64,
    },
    /// A confirmed tick produced a different checksum after re-simulation.
    #[error("checksum changed at tick {tick}: expected {expected:#018x}, got {actual:#018x}")]
    ChecksumMismatch {
        /// Tick that changed.
        tick: u64,
        /// Checksum recorded before the rollback.
        expected: u64,
        /// Checksum produced after the rollback.
        actual: u64,
    },
    /// Peers disagree on the checksum of the same tick.
    #[error("desync at tick {tick}: peers reported {checksums:?}")]
    Desync {
        /// Tick where peers diverge.
        tick: u64,
        /// Distinct checksums observed for that tick.
        checksums: Vec<u64>,
    },
    /// Peers were advanced from different ticks.
    #[error("peers are at different ticks: {ticks:?}")]
    TickMismatch {
        /// Current tick of every peer, in peer order.
        ticks: Vec<u64>,
    },
    /// A configuration value is invalid.
    #[error("invalid lockstep configuration: {0}")]
    InvalidConfig(&'static str),
    /// A transport reported an error.
    #[error("transport error: {0}")]
    Transport(String),
    /// Restoring a snapshot failed.
    #[error(transparent)]
    Restore(#[from] PersistenceError),
}

/// Convenience alias for lockstep results.
pub type LockstepResult<T> = Result<T, LockstepError>;
