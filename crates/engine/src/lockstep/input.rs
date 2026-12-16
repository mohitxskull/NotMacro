//! Per-tick input collection, confirmation and prediction.

use std::collections::btree_map::Entry;
use std::collections::BTreeMap;

use super::{LockstepError, LockstepResult};

/// How many ticks ahead of the confirmed tick an input may be stored.
///
/// An input further ahead cannot be used by a bounded rollback window and would
/// let a peer's input maps grow without bound, so [`InputBuffer`] rejects it
/// with [`LockstepError::InputTooFar`]. The highest accepted tick is
/// `confirmed_tick + INPUT_HORIZON` (saturating).
pub const INPUT_HORIZON: u64 = 4096;

/// Stable identifier for one player in a session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PlayerId(u16);

impl PlayerId {
    /// Creates a player id.
    pub const fn new(id: u16) -> Self {
        Self(id)
    }

    /// The numeric id.
    pub const fn get(self) -> u16 {
        self.0
    }

    /// The id as a `usize`, for indexing per-player arrays.
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// One tick's inputs, keyed by player in ascending player order.
///
/// A missing player reads as an empty slice, so a game can decode a fixed
/// layout without checking presence first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FrameInputs {
    inputs: BTreeMap<PlayerId, Vec<u8>>,
}

impl FrameInputs {
    /// Creates an empty frame.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts or replaces one player's input.
    pub fn insert(&mut self, player: PlayerId, payload: impl Into<Vec<u8>>) {
        self.inputs.insert(player, payload.into());
    }

    /// One player's input, or an empty slice when absent.
    pub fn get(&self, player: PlayerId) -> &[u8] {
        self.inputs.get(&player).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Whether a player has an entry (an empty payload still counts).
    pub fn contains(&self, player: PlayerId) -> bool {
        self.inputs.contains_key(&player)
    }

    /// Iterates `(player, payload)` in ascending player order.
    pub fn iter(&self) -> impl Iterator<Item = (PlayerId, &[u8])> {
        self.inputs
            .iter()
            .map(|(player, payload)| (*player, payload.as_slice()))
    }

    /// Number of players present.
    pub fn len(&self) -> usize {
        self.inputs.len()
    }

    /// Whether no player is present.
    pub fn is_empty(&self) -> bool {
        self.inputs.is_empty()
    }
}

/// Collects local and remote inputs per tick and predicts missing ones.
///
/// Local input is authoritative and stored separately; remote input is
/// confirmed as it arrives. A tick is *confirmed* once every configured player
/// has an input for it (local or remote). Missing inputs are predicted by
/// repeating the player's most recent known input, which is deterministic for
/// a given history.
#[derive(Clone, Debug)]
pub struct InputBuffer {
    local: PlayerId,
    players: Vec<PlayerId>,
    remote: BTreeMap<u64, FrameInputs>,
    local_inputs: BTreeMap<u64, Vec<u8>>,
    confirmed_tick: u64,
    /// Newest input per player dropped by pruning, kept so prediction for
    /// later ticks does not depend on how much rollback history a peer has
    /// pruned.
    pruned_latest: BTreeMap<PlayerId, (u64, Vec<u8>)>,
}

impl InputBuffer {
    /// Creates a buffer for `local` and the sorted, de-duplicated `players`.
    ///
    /// Fails when the list is empty, contains duplicates, or omits `local`.
    pub fn new(
        local: PlayerId,
        players: impl IntoIterator<Item = PlayerId>,
    ) -> LockstepResult<Self> {
        let mut players: Vec<PlayerId> = players.into_iter().collect();
        if players.is_empty() {
            return Err(LockstepError::NoPlayers);
        }
        players.sort_unstable();
        if let Some(pair) = players.windows(2).find(|pair| pair[0] == pair[1]) {
            return Err(LockstepError::DuplicatePlayer(pair[0]));
        }
        if !players.contains(&local) {
            return Err(LockstepError::UnknownLocalPlayer(local));
        }
        Ok(Self {
            local,
            players,
            remote: BTreeMap::new(),
            local_inputs: BTreeMap::new(),
            confirmed_tick: 0,
            pruned_latest: BTreeMap::new(),
        })
    }

    /// The local player.
    pub fn local_player(&self) -> PlayerId {
        self.local
    }

    /// Every configured player, sorted ascending.
    pub fn players(&self) -> &[PlayerId] {
        &self.players
    }

    /// First tick that is not yet fully confirmed.
    pub fn confirmed_tick(&self) -> u64 {
        self.confirmed_tick
    }

    /// Whether every player's input for `tick` is known.
    pub fn is_confirmed(&self, tick: u64) -> bool {
        self.players.iter().all(|&player| {
            if player == self.local {
                self.local_inputs.contains_key(&tick)
            } else {
                self.remote
                    .get(&tick)
                    .is_some_and(|frame| frame.contains(player))
            }
        })
    }

    /// Stores the local player's input for `tick`.
    ///
    /// Re-submitting the same payload is idempotent; a different payload for
    /// the same tick is a [`LockstepError::ConflictingInput`]. Input for an
    /// already confirmed tick is rejected: the local player must supply its
    /// input before that tick is simulated.
    pub fn submit_local(&mut self, tick: u64, payload: impl Into<Vec<u8>>) -> LockstepResult<()> {
        let payload = payload.into();
        if tick < self.confirmed_tick {
            return Err(LockstepError::StaleInput { tick });
        }
        self.check_horizon(tick)?;
        match self.local_inputs.entry(tick) {
            Entry::Occupied(entry) => {
                if entry.get() != &payload {
                    return Err(LockstepError::ConflictingInput {
                        tick,
                        player: self.local,
                    });
                }
            }
            Entry::Vacant(entry) => {
                entry.insert(payload);
            }
        }
        self.advance_cursor();
        Ok(())
    }

    /// Stores a remote player's input for `tick`.
    ///
    /// The player must be configured and must not be the local player.
    /// Duplicate identical payloads are accepted; conflicting ones are
    /// rejected.
    pub fn submit_remote(
        &mut self,
        tick: u64,
        player: PlayerId,
        payload: impl Into<Vec<u8>>,
    ) -> LockstepResult<()> {
        if player == self.local {
            return Err(LockstepError::RemoteInputForLocal);
        }
        if !self.players.contains(&player) {
            return Err(LockstepError::UnknownPlayer(player));
        }
        let payload = payload.into();
        if tick < self.confirmed_tick {
            return match self
                .remote
                .get(&tick)
                .and_then(|frame| frame.inputs.get(&player))
            {
                Some(existing) if existing == &payload => Ok(()),
                Some(_) => Err(LockstepError::ConflictingInput { tick, player }),
                None => Err(LockstepError::StaleInput { tick }),
            };
        }
        self.check_horizon(tick)?;
        let inserted = {
            let frame = self.remote.entry(tick).or_default();
            match frame.inputs.entry(player) {
                Entry::Occupied(entry) => {
                    if entry.get() != &payload {
                        return Err(LockstepError::ConflictingInput { tick, player });
                    }
                    false
                }
                Entry::Vacant(entry) => {
                    entry.insert(payload);
                    true
                }
            }
        };
        if inserted {
            self.advance_cursor();
        }
        Ok(())
    }

    /// Inputs used to simulate `tick`: confirmed values where known, otherwise
    /// the player's most recent known value (or an empty payload).
    pub fn inputs_for(&self, tick: u64) -> FrameInputs {
        let mut frame = FrameInputs::new();
        for &player in &self.players {
            let exact = if player == self.local {
                self.local_inputs.get(&tick)
            } else {
                self.remote
                    .get(&tick)
                    .and_then(|frame| frame.inputs.get(&player))
            };
            if let Some(payload) = exact {
                frame.insert(player, payload.clone());
            } else if let Some(payload) = self.latest_known(player, tick) {
                frame.insert(player, payload);
            }
        }
        frame
    }

    /// Drops stored inputs older than `tick`.
    ///
    /// The session calls this with the state ring's oldest tick: nothing older
    /// can be rolled back to, so nothing older needs to be kept for replay.
    /// Each player's newest input below `tick` is remembered anyway, because
    /// prediction for later ticks repeats it and must not depend on how much
    /// history a peer happened to prune.
    pub fn prune_before(&mut self, tick: u64) {
        for index in 0..self.players.len() {
            let player = self.players[index];
            let latest = if player == self.local {
                self.local_inputs
                    .range(..tick)
                    .next_back()
                    .map(|(&at, payload)| (at, payload.clone()))
            } else {
                self.remote.range(..tick).rev().find_map(|(&at, frame)| {
                    frame
                        .inputs
                        .get(&player)
                        .map(|payload| (at, payload.clone()))
                })
            };
            if let Some((at, payload)) = latest {
                let newer = self
                    .pruned_latest
                    .get(&player)
                    .is_none_or(|(known, _)| at > *known);
                if newer {
                    self.pruned_latest.insert(player, (at, payload));
                }
            }
        }
        self.remote = self.remote.split_off(&tick);
        self.local_inputs = self.local_inputs.split_off(&tick);
    }

    fn latest_known(&self, player: PlayerId, tick: u64) -> Option<Vec<u8>> {
        let stored = if player == self.local {
            self.local_inputs
                .range(..=tick)
                .next_back()
                .map(|(&at, payload)| (at, payload.clone()))
        } else {
            // Each player keeps its own last-known value: the newest remote
            // frame may belong to another player entirely, so scan backwards
            // until this player appears.
            self.remote.range(..=tick).rev().find_map(|(&at, frame)| {
                frame
                    .inputs
                    .get(&player)
                    .map(|payload| (at, payload.clone()))
            })
        };
        let pruned = self
            .pruned_latest
            .get(&player)
            .filter(|(at, _)| *at <= tick)
            .map(|(at, payload)| (*at, payload.clone()));
        match (stored, pruned) {
            (Some((at, payload)), Some((pruned_at, pruned))) => {
                Some(if at >= pruned_at { payload } else { pruned })
            }
            (Some((_, payload)), None) | (None, Some((_, payload))) => Some(payload),
            (None, None) => None,
        }
    }

    /// Rejects an input further than [`INPUT_HORIZON`] ticks past the confirmed
    /// timeline.
    fn check_horizon(&self, tick: u64) -> LockstepResult<()> {
        let horizon = self.confirmed_tick.saturating_add(INPUT_HORIZON);
        if tick > horizon {
            return Err(LockstepError::InputTooFar { tick, horizon });
        }
        Ok(())
    }

    fn advance_cursor(&mut self) {
        // `confirmed_tick` is the next tick to confirm, so it stops at the
        // last representable tick instead of wrapping or spinning forever.
        while self.confirmed_tick != u64::MAX && self.is_confirmed(self.confirmed_tick) {
            self.confirmed_tick += 1;
        }
    }
}

#[cfg(test)]
mod tests;
