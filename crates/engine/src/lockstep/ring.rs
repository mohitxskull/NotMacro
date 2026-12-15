//! Fixed-capacity ring of pre-tick state snapshots.

use std::collections::VecDeque;

use super::{LockstepError, LockstepResult};

/// One stored state, captured just before its tick was simulated.
#[derive(Clone, Debug, PartialEq, Eq)]
struct StoredState {
    tick: u64,
    bytes: Vec<u8>,
}

/// A bounded, tick-indexed ring of serialised simulation states.
///
/// The session pushes the state *before* simulating each tick. A rollback to
/// tick `T` truncates everything at or after `T` and returns the stored state,
/// so re-simulation starts from exactly the same bytes as the first run.
///
/// Entries are contiguous ticks in ascending order. When the ring is full the
/// oldest state is dropped, which is what bounds how far a rollback can go.
#[derive(Clone, Debug)]
pub struct StateRing {
    capacity: usize,
    entries: VecDeque<StoredState>,
}

impl StateRing {
    /// Creates a ring holding at most `capacity` states (clamped to one).
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: VecDeque::new(),
        }
    }

    /// Number of stored states.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the ring is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Maximum number of stored states.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Oldest tick still stored.
    pub fn oldest_tick(&self) -> Option<u64> {
        self.entries.front().map(|entry| entry.tick)
    }

    /// Newest tick still stored.
    pub fn newest_tick(&self) -> Option<u64> {
        self.entries.back().map(|entry| entry.tick)
    }

    /// Stores `bytes` as the pre-state of `tick`.
    ///
    /// Ticks must be pushed in ascending, contiguous order; pushing the tick
    /// after the newest one (or any tick into an empty ring) is required.
    pub fn push(&mut self, tick: u64, bytes: Vec<u8>) -> LockstepResult<()> {
        if let Some(newest) = self.newest_tick() {
            let expected = newest.saturating_add(1);
            if tick != expected {
                return Err(LockstepError::RingOutOfOrder {
                    expected,
                    got: tick,
                });
            }
        }
        if self.entries.len() == self.capacity {
            self.entries.pop_front();
        }
        self.entries.push_back(StoredState { tick, bytes });
        Ok(())
    }

    /// The pre-state stored for `tick`, if still present.
    pub fn get(&self, tick: u64) -> Option<&[u8]> {
        self.position(tick)
            .map(|index| self.entries[index].bytes.as_slice())
    }

    /// Removes and returns the pre-state for `tick` together with every later
    /// state.
    ///
    /// Returns `None` when `tick` is outside the stored window. On success the
    /// ring's newest tick is `tick - 1` (or it is empty for `tick == 0`), ready
    /// to be pushed again during re-simulation.
    pub fn truncate_from(&mut self, tick: u64) -> Option<Vec<u8>> {
        let index = self.position(tick)?;
        let stored = self.entries[index].clone();
        self.entries.truncate(index);
        Some(stored.bytes)
    }

    /// Drops every stored state.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    fn position(&self, tick: u64) -> Option<usize> {
        let oldest = self.oldest_tick()?;
        if tick < oldest {
            return None;
        }
        let index = usize::try_from(tick - oldest).ok()?;
        (index < self.entries.len()).then_some(index)
    }
}

#[cfg(test)]
mod tests {
    use super::StateRing;

    #[test]
    fn pushes_are_contiguous_and_oldest_is_dropped() {
        let mut ring = StateRing::new(2);
        ring.push(0, vec![0]).unwrap();
        ring.push(1, vec![1]).unwrap();
        ring.push(2, vec![2]).unwrap();
        assert_eq!(ring.len(), 2);
        assert_eq!(ring.oldest_tick(), Some(1));
        assert_eq!(ring.newest_tick(), Some(2));
        assert_eq!(ring.get(0), None);
        assert_eq!(ring.get(2), Some(&[2u8][..]));
    }

    #[test]
    fn truncate_returns_the_tick_and_drops_later_ones() {
        let mut ring = StateRing::new(4);
        for tick in 0..4 {
            ring.push(tick, vec![tick as u8]).unwrap();
        }
        assert_eq!(ring.truncate_from(1), Some(vec![1]));
        assert_eq!(ring.newest_tick(), Some(0));
        assert_eq!(ring.truncate_from(9), None);
        ring.push(1, vec![9]).unwrap();
        assert_eq!(ring.get(1), Some(&[9u8][..]));
    }

    #[test]
    fn out_of_order_pushes_are_rejected() {
        let mut ring = StateRing::new(4);
        ring.push(0, vec![]).unwrap();
        let error = ring.push(2, vec![]).unwrap_err();
        assert_eq!(
            error,
            crate::lockstep::LockstepError::RingOutOfOrder {
                expected: 1,
                got: 2
            }
        );
    }
}
