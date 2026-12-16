//! Lockstep/rollback session layer built on the engine's determinism
//! primitives.
//!
//! # What it provides
//!
//! - [`InputBuffer`]: per-tick input collection, confirmation and prediction.
//! - [`StateRing`]: a bounded ring of pre-tick [`Snapshot`](crate::persistence::Snapshot)
//!   states.
//! - [`RollbackSession`]: predicts missing inputs, simulates ahead, and on late
//!   input restores the oldest affected snapshot and re-simulates. Ticks whose
//!   inputs were already final are verified to reproduce their checksums.
//! - [`SyncTestSession`]: runs several peers and compares checksums over the
//!   last N ticks, reporting a desync with the divergent values.
//! - [`Transport`] / [`MemoryTransport`]: the message seam. No sockets are
//!   involved here; a real transport only has to deliver [`Message`]s reliably
//!   and in per-sender order.
//!
//! # Determinism contract
//!
//! [`SessionState::step`] must be a pure function of the state and the
//! `(tick, inputs)` it receives, and [`SessionState::checksum`] must cover all
//! state that affects future ticks. [`SessionState`] extends the engine's
//! [`Snapshot`](crate::persistence::Snapshot) trait, so a world that also owns a
//! [`Simulation`](crate::sim::Simulation) should append
//! `Simulation::snapshot` to its own snapshot and restore it in `restore`.
//! [`StateHash`](crate::sim::StateHash) is the matching checksum accumulator.
//!
//! # Transport in a real game
//!
//! Each peer owns a [`RollbackSession`] and a transport endpoint. Every tick it
//! submits its local input, calls [`RollbackSession::advance`], and drains
//! incoming messages with [`RollbackSession::consume_transport`]. Inputs must
//! be broadcast reliably; checksums are advisory and may be sent every few
//! ticks. A network implementation maps [`Message`] to its wire format (the
//! engine's `ByteWriter`/`ByteReader` are a natural codec) and implements
//! [`Transport`]; nothing in this module opens a socket.

mod error;
mod input;
mod ring;
mod session;
mod sync;
mod transport;

#[cfg(test)]
mod tests;

pub use error::{LockstepError, LockstepResult};
pub use input::{FrameInputs, InputBuffer, PlayerId, INPUT_HORIZON};
pub use ring::StateRing;
pub use session::{RollbackSession, SessionConfig, SessionState};
pub use sync::SyncTestSession;
pub use transport::{pump, MemoryTransport, Message, Transport};
