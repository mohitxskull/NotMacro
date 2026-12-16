//! Snapshot encoding and restore for the AI behaviour stack.

use notmacro_engine::prelude::PersistenceError;
use notmacro_engine::prelude::{Cadence, StateHash};

use super::super::plan::{AiPlan, AiState, AiSub};
use super::{AiManager, AiStep, AI_DECISION_PERIOD};
use crate::world::economy::TEAM_COUNT;

impl AiManager {
    /// Mixes the HSM state into a state checksum.
    pub fn hash_into(&self, hash: &mut StateHash) {
        hash.add_u8(self.team);
        hash.add_u32(self.stack.len() as u32);
        for step in &self.stack {
            match *step {
                AiStep::Plan { plan, sub } => {
                    hash.add_u8(0);
                    hash.add_u8(plan.code());
                    hash.add_u8(sub.code());
                }
                AiStep::Sub { sub, state } => {
                    hash.add_u8(1);
                    hash.add_u8(sub.code());
                    hash.add_u8(state.code());
                }
                AiStep::Leaf { state, timer } => {
                    hash.add_u8(2);
                    hash.add_u8(state.code());
                    hash.add_u32(timer);
                }
            }
        }
    }

    /// Appends the manager's complete state to `out` for a save snapshot.
    ///
    /// The team, the behaviour stack and each frame's cursor/timer are encoded;
    /// the cadence is a compile-time constant and is recreated on restore.
    ///
    /// The frame count is a `u32` in the format. A longer stack is impossible
    /// in practice (each frame is at least a byte, so it would need over 4 GiB
    /// of stack), but it is reported as [`PersistenceError::EncodeOverflow`]
    /// instead of panicking; the infallible [`Snapshot`] entry point then
    /// writes nothing and the save is rejected cleanly on restore.
    ///
    /// [`Snapshot`]: notmacro_engine::prelude::Snapshot
    pub(crate) fn snapshot_state(&self, out: &mut Vec<u8>) -> Result<(), PersistenceError> {
        out.push(self.team);
        let count =
            u32::try_from(self.stack.len()).map_err(|_| PersistenceError::EncodeOverflow)?;
        out.extend_from_slice(&count.to_le_bytes());
        for step in &self.stack {
            match *step {
                AiStep::Plan { plan, sub } => {
                    out.push(0);
                    out.push(plan.code());
                    out.push(sub.code());
                }
                AiStep::Sub { sub, state } => {
                    out.push(1);
                    out.push(sub.code());
                    out.push(state.code());
                }
                AiStep::Leaf { state, timer } => {
                    out.push(2);
                    out.push(state.code());
                    out.extend_from_slice(&timer.to_le_bytes());
                }
            }
        }
        Ok(())
    }

    /// Restores state written by [`AiManager::snapshot_state`].
    ///
    /// Nothing is changed if `bytes` is malformed or has trailing data.
    pub(crate) fn restore_state(&mut self, bytes: &[u8]) -> Result<(), PersistenceError> {
        let mut cursor = Cursor::new(bytes);
        let team = cursor.u8()?;
        // The team indexes the per-team tables, so an unknown byte must be a
        // decode error instead of a live team.
        if team as usize >= TEAM_COUNT {
            return Err(PersistenceError::InvalidTag { tag: team });
        }
        let count = cursor.u32()? as usize;
        // Each frame needs at least a tag byte.
        if count > cursor.remaining() {
            return Err(PersistenceError::Truncated);
        }
        let mut stack = Vec::with_capacity(count);
        for _ in 0..count {
            stack.push(match cursor.u8()? {
                0 => AiStep::Plan {
                    plan: plan_from_code(cursor.u8()?)?,
                    sub: sub_from_code(cursor.u8()?)?,
                },
                1 => AiStep::Sub {
                    sub: sub_from_code(cursor.u8()?)?,
                    state: state_from_code(cursor.u8()?)?,
                },
                2 => AiStep::Leaf {
                    state: state_from_code(cursor.u8()?)?,
                    timer: cursor.u32()?,
                },
                _ => return Err(PersistenceError::Truncated),
            });
        }
        cursor.finish()?;

        self.team = team;
        self.cadence = Cadence::new(AI_DECISION_PERIOD);
        self.stack = stack;
        Ok(())
    }
}

fn plan_from_code(code: u8) -> Result<AiPlan, PersistenceError> {
    AiPlan::ALL
        .into_iter()
        .find(|plan| plan.code() == code)
        .ok_or(PersistenceError::Truncated)
}

fn sub_from_code(code: u8) -> Result<AiSub, PersistenceError> {
    [AiSub::QueueUnits, AiSub::Gather, AiSub::MoveTo]
        .into_iter()
        .find(|sub| sub.code() == code)
        .ok_or(PersistenceError::Truncated)
}

fn state_from_code(code: u8) -> Result<AiState, PersistenceError> {
    [AiState::Produce, AiState::Move, AiState::Wait]
        .into_iter()
        .find(|state| state.code() == code)
        .ok_or(PersistenceError::Truncated)
}

/// Bounds-checked reader for the AI state payload.
struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.pos
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], PersistenceError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(PersistenceError::Truncated)?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or(PersistenceError::Truncated)?;
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, PersistenceError> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, PersistenceError> {
        let bytes: [u8; 4] = self
            .take(4)?
            .try_into()
            .map_err(|_| PersistenceError::Truncated)?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn finish(self) -> Result<(), PersistenceError> {
        if self.pos == self.bytes.len() {
            Ok(())
        } else {
            Err(PersistenceError::TrailingBytes)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::AI_TEAM;

    #[test]
    fn restore_rejects_a_team_outside_the_roster_without_mutating() {
        let mut manager = AiManager::new(AI_TEAM);
        let bad = TEAM_COUNT as u8;
        let bytes = [bad, 0, 0, 0, 0];
        assert!(matches!(
            manager.restore_state(&bytes),
            Err(PersistenceError::InvalidTag { tag }) if tag == bad
        ));
        assert_eq!(manager.team, AI_TEAM, "a failed restore changes nothing");
        assert!(manager.stack.is_empty());
    }

    #[test]
    fn an_empty_stack_round_trips() {
        let manager = AiManager::new(AI_TEAM);
        let mut bytes = Vec::new();
        manager.snapshot_state(&mut bytes).expect("small stack");

        let mut restored = AiManager::new(0);
        restored.restore_state(&bytes).expect("valid state");
        assert_eq!(restored.team, AI_TEAM);
        assert!(restored.stack.is_empty());
    }
}
