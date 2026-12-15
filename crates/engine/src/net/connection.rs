//! Per-connection generations and the ordered inbox shared with the readers.
//!
//! Each connection has a monotonic *generation*, and messages are queued per
//! `(sender, generation)`. A generation is only delivered once every older
//! generation of that sender has been drained and closed, so a reconnecting
//! peer can never overtake messages still in flight on its previous connection
//! - regardless of which reader thread runs first.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::lockstep::{Message, PlayerId};

/// How long a replaced connection may keep draining before its reader is
/// evicted.
///
/// A reconnect starts a new generation immediately, but the old reader is
/// allowed to finish delivering what the peer already sent, because order is
/// never violated by waiting. If the peer never closes the old socket, this
/// bound stops the new generation from being withheld forever: bytes still
/// unread on the old connection after the grace period are dropped, and the
/// session must resync. Ordering is preserved either way - a newer generation
/// is never delivered before an older one.
pub(super) const RECONNECT_DRAIN_GRACE: Duration = Duration::from_secs(2);

/// State shared with the reader threads.
pub(super) struct Shared {
    state: Mutex<SharedState>,
    shutdown: AtomicBool,
}

#[derive(Default)]
struct SharedState {
    /// Sender of the last delivered message, so senders are served round-robin
    /// instead of one flooding out the others.
    last_sender: Option<PlayerId>,
    senders: BTreeMap<PlayerId, SenderQueue>,
}

/// One sender's connections, oldest generation first.
#[derive(Default)]
struct SenderQueue {
    connections: BTreeMap<u64, ConnectionQueue>,
}

/// Messages decoded from one connection, plus its lifecycle.
struct ConnectionQueue {
    messages: VecDeque<Message>,
    closed: bool,
    /// Set once a newer connection from the same sender is accepted: after
    /// this instant an unread, still-open connection is evicted.
    evict_at: Option<Instant>,
    /// The reader has been told to stop (checked once per read poll).
    evicted: bool,
}

impl ConnectionQueue {
    fn new() -> Self {
        Self {
            messages: VecDeque::new(),
            closed: false,
            evict_at: None,
            evicted: false,
        }
    }
}

impl SenderQueue {
    /// Pops the oldest message that may be delivered.
    ///
    /// The oldest generation is served first; finished generations are
    /// discarded. Returns `None` while the oldest generation is still open and
    /// empty, which deliberately withholds newer generations to keep order.
    fn pop_next(&mut self) -> Option<Message> {
        loop {
            let generation = *self.connections.keys().next()?;
            let connection = self
                .connections
                .get_mut(&generation)
                .expect("generation came from the same map");
            if let Some(message) = connection.messages.pop_front() {
                return Some(message);
            }
            if connection.closed {
                self.connections.remove(&generation);
            } else {
                return None;
            }
        }
    }
}

impl Shared {
    /// Creates shared state with no connections and shutdown clear.
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(SharedState::default()),
            shutdown: AtomicBool::new(false),
        }
    }

    fn lock(&self) -> MutexGuard<'_, SharedState> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Number of decoded messages not yet delivered.
    pub(super) fn queued(&self) -> usize {
        let state = self.lock();
        state
            .senders
            .values()
            .flat_map(|queue| queue.connections.values())
            .map(|connection| connection.messages.len())
            .sum()
    }

    /// The shutdown flag, polled by readers during blocking reads.
    pub(super) fn shutdown_flag(&self) -> &AtomicBool {
        &self.shutdown
    }

    /// Asks every reader to stop.
    pub(super) fn request_shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
    }

    /// Registers a connection and returns its generation.
    ///
    /// `sequence` is the sender's monotonic handshake number. It is normally
    /// the generation itself; if a peer ever presents a non-increasing value
    /// (duplicate or replayed connection) it is bumped past the newest one so
    /// a BTreeMap insert can never overwrite a queue that still has messages.
    pub(super) fn open(&self, player: PlayerId, sequence: u64) -> u64 {
        let mut state = self.lock();
        let queue = state.senders.entry(player).or_default();
        let generation = match queue.connections.last_key_value() {
            Some((&newest, _)) if sequence <= newest => newest.wrapping_add(1),
            _ => sequence,
        };
        // The new generation supersedes every still-open older one: give them
        // a bounded grace period to drain, then evict them (keeping the
        // earliest deadline if a previous reconnect already set one).
        let deadline = Instant::now() + RECONNECT_DRAIN_GRACE;
        for connection in queue.connections.values_mut() {
            if !connection.closed && connection.evict_at.is_none() {
                connection.evict_at = Some(deadline);
            }
        }
        queue.connections.insert(generation, ConnectionQueue::new());
        generation
    }

    /// Whether the reader for `(player, generation)` should stop.
    ///
    /// True on shutdown, and for a replaced connection whose drain grace
    /// expired (it is marked evicted, so the answer stays true).
    pub(super) fn should_stop(&self, player: PlayerId, generation: u64) -> bool {
        if self.shutdown.load(Ordering::Relaxed) {
            return true;
        }
        let mut state = self.lock();
        let Some(connection) = state
            .senders
            .get_mut(&player)
            .and_then(|queue| queue.connections.get_mut(&generation))
        else {
            return true;
        };
        if connection.evicted {
            return true;
        }
        if connection
            .evict_at
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            connection.evicted = true;
            return true;
        }
        false
    }

    /// Queues a message decoded from `player`'s connection `generation`.
    pub(super) fn push(&self, player: PlayerId, generation: u64, message: Message) {
        let mut state = self.lock();
        if let Some(connection) = state
            .senders
            .get_mut(&player)
            .and_then(|queue| queue.connections.get_mut(&generation))
        {
            connection.messages.push_back(message);
        }
    }

    /// Records that a connection's reader has exited (EOF, error or shutdown).
    pub(super) fn close(&self, player: PlayerId, generation: u64) {
        let mut state = self.lock();
        if let Some(connection) = state
            .senders
            .get_mut(&player)
            .and_then(|queue| queue.connections.get_mut(&generation))
        {
            connection.closed = true;
        }
    }

    /// Pops the next deliverable message in per-sender order.
    pub(super) fn receive(&self) -> Option<(PlayerId, Message)> {
        use std::ops::Bound::{Excluded, Unbounded};

        let mut state = self.lock();
        let after = state.last_sender;
        let mut found = None;
        if let Some(after) = after {
            for (&player, queue) in state.senders.range_mut((Excluded(after), Unbounded)) {
                if let Some(message) = queue.pop_next() {
                    found = Some((player, message));
                    break;
                }
            }
        }
        if found.is_none() {
            for (&player, queue) in state.senders.iter_mut() {
                if let Some(message) = queue.pop_next() {
                    found = Some((player, message));
                    break;
                }
            }
        }
        if let Some((player, _)) = &found {
            state.last_sender = Some(*player);
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn replaced_connection_is_evicted_after_the_grace_period() {
        let shared = Shared::new();
        let player = PlayerId::new(0);
        let old = shared.open(player, 0);
        let new = shared.open(player, 1);
        assert!(
            !shared.should_stop(player, old),
            "the old reader may drain during the grace period"
        );
        assert!(!shared.should_stop(player, new));

        // Force the old connection past its deadline instead of sleeping 2 s.
        {
            let mut state = shared.lock();
            let connection = state
                .senders
                .get_mut(&player)
                .unwrap()
                .connections
                .get_mut(&old)
                .unwrap();
            connection.evict_at = Some(Instant::now() - Duration::from_millis(1));
        }
        assert!(
            shared.should_stop(player, old),
            "a stuck generation is evicted once the grace period expires"
        );
        assert!(shared.should_stop(player, old), "eviction is sticky");
        assert!(
            !shared.should_stop(player, new),
            "the new generation is live"
        );
    }
}
