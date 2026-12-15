//! Sync-test session: compares peer checksums over a sliding window.

use std::collections::VecDeque;

use super::{LockstepError, LockstepResult, RollbackSession, SessionState};

/// One tick's checksums, one optional value per peer.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SyncRecord {
    tick: u64,
    checksums: Vec<Option<u64>>,
}

/// Runs several peers in lockstep and compares their checksums over the last
/// `window` simulated ticks.
///
/// This is the classic "sync test": every peer runs the same deterministic
/// world with the same confirmed inputs but may receive them at different
/// times (and therefore roll back differently). If the final checksums for a
/// tick disagree, the session reports a [`LockstepError::Desync`] with the
/// distinct values.
pub struct SyncTestSession<S: SessionState> {
    peers: Vec<RollbackSession<S>>,
    window: usize,
    history: VecDeque<SyncRecord>,
}

impl<S: SessionState> SyncTestSession<S> {
    /// Wraps already-constructed peers and keeps the last `window` ticks.
    pub fn new(peers: Vec<RollbackSession<S>>, window: usize) -> LockstepResult<Self> {
        if peers.is_empty() {
            return Err(LockstepError::NoPlayers);
        }
        if window == 0 {
            return Err(LockstepError::InvalidConfig("sync window must be non-zero"));
        }
        Ok(Self {
            peers,
            window,
            history: VecDeque::new(),
        })
    }

    /// The peers, in order.
    pub fn peers(&self) -> &[RollbackSession<S>] {
        &self.peers
    }

    /// One peer.
    pub fn peer(&self, index: usize) -> Option<&RollbackSession<S>> {
        self.peers.get(index)
    }

    /// One peer, mutably, for submitting inputs directly.
    pub fn peer_mut(&mut self, index: usize) -> Option<&mut RollbackSession<S>> {
        self.peers.get_mut(index)
    }

    /// Number of ticks currently compared.
    pub fn history_len(&self) -> usize {
        self.history.len()
    }

    /// Advances every peer by one tick and compares the window.
    ///
    /// Peers must be at the same tick. Returns
    /// [`LockstepError::Desync`] as soon as a tick in the window has more than
    /// one distinct checksum.
    pub fn advance(&mut self) -> LockstepResult<()> {
        let tick = self.peers[0].current_tick();
        let ticks: Vec<u64> = self
            .peers
            .iter()
            .map(RollbackSession::current_tick)
            .collect();
        if ticks.iter().any(|&current| current != tick) {
            return Err(LockstepError::TickMismatch { ticks });
        }
        for peer in &mut self.peers {
            peer.advance()?;
        }
        let checksums = self
            .peers
            .iter()
            .map(|peer| peer.checksum_at(tick))
            .collect();
        self.history.push_back(SyncRecord { tick, checksums });
        if self.history.len() > self.window {
            self.history.pop_front();
        }
        self.compare()
    }

    /// Delivers one player's input to every peer except `source`.
    ///
    /// Use this to model late or out-of-order delivery: the receiving peers
    /// roll back if the tick was already simulated.
    pub fn deliver_input(
        &mut self,
        source: usize,
        tick: u64,
        payload: impl Into<Vec<u8>>,
    ) -> LockstepResult<()> {
        let Some(player) = self.peers.get(source).map(RollbackSession::local_player) else {
            return Err(LockstepError::NoPlayers);
        };
        let payload = payload.into();
        for (index, peer) in self.peers.iter_mut().enumerate() {
            if index != source {
                peer.submit_remote(tick, player, payload.clone())?;
            }
        }
        Ok(())
    }

    /// Compares the current window without advancing.
    pub fn check(&self) -> LockstepResult<()> {
        self.compare()
    }

    fn compare(&self) -> LockstepResult<()> {
        for record in &self.history {
            let mut values: Vec<u64> = record.checksums.iter().flatten().copied().collect();
            values.sort_unstable();
            values.dedup();
            if values.len() > 1 {
                return Err(LockstepError::Desync {
                    tick: record.tick,
                    checksums: values,
                });
            }
        }
        Ok(())
    }
}
