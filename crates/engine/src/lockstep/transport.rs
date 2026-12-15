//! Message types and the local in-memory transport boundary.
//!
//! No sockets are involved. [`Transport`] is the seam a real network
//! implementation plugs into: deliver [`Message`]s reliably and in per-sender
//! order, and the session layer does the rest. A UDP/TCP/WebRTC transport only
//! has to map its wire format to these two variants.

use std::collections::VecDeque;

use super::PlayerId;

/// One lockstep message between peers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    /// One player's input for a tick.
    Input {
        /// Tick the input applies to.
        tick: u64,
        /// Player that produced it.
        player: PlayerId,
        /// Opaque game-defined input bytes.
        payload: Vec<u8>,
    },
    /// One peer's checksum for a tick, used for desync detection.
    Checksum {
        /// Tick the checksum covers.
        tick: u64,
        /// Game-defined state checksum.
        checksum: u64,
    },
}

impl Message {
    /// Creates an input message.
    pub fn input(tick: u64, player: PlayerId, payload: impl Into<Vec<u8>>) -> Self {
        Self::Input {
            tick,
            player,
            payload: payload.into(),
        }
    }

    /// Creates a checksum message.
    pub fn checksum(tick: u64, checksum: u64) -> Self {
        Self::Checksum { tick, checksum }
    }

    /// The tick this message refers to.
    pub fn tick(&self) -> u64 {
        match self {
            Self::Input { tick, .. } | Self::Checksum { tick, .. } => *tick,
        }
    }
}

/// The transport seam between lockstep peers.
///
/// Implementations must preserve per-sender message order and must not drop
/// [`Message::Input`] messages: losing an input stalls the confirmed timeline
/// forever. [`Message::Checksum`] messages may be best-effort. A real
/// implementation would serialise messages with a versioned codec (the engine's
/// `ByteWriter`/`ByteReader` are a natural fit) and send them over a reliable
/// channel.
pub trait Transport {
    /// Queues `message` for `to`.
    fn send(&mut self, to: PlayerId, message: Message);

    /// Returns the next message addressed to this peer, if any.
    fn receive(&mut self) -> Option<(PlayerId, Message)>;
}

/// An in-memory transport for tests and local sync sessions.
///
/// Messages sit in an outbox until a driver moves them into another peer's
/// inbox with [`MemoryTransport::deliver`]. This models a lossless, ordered
/// link without involving the OS.
#[derive(Clone, Debug, Default)]
pub struct MemoryTransport {
    local: PlayerId,
    inbox: VecDeque<(PlayerId, Message)>,
    outbox: VecDeque<(PlayerId, Message)>,
}

impl MemoryTransport {
    /// Creates an endpoint for `local`.
    pub fn new(local: PlayerId) -> Self {
        Self {
            local,
            inbox: VecDeque::new(),
            outbox: VecDeque::new(),
        }
    }

    /// This endpoint's player.
    pub fn local(&self) -> PlayerId {
        self.local
    }

    /// Puts a message into this endpoint's inbox.
    pub fn deliver(&mut self, from: PlayerId, message: Message) {
        self.inbox.push_back((from, message));
    }

    /// Drains everything this endpoint has sent.
    pub fn take_outbox(&mut self) -> impl Iterator<Item = (PlayerId, Message)> + '_ {
        self.outbox.drain(..)
    }

    /// Number of queued incoming messages.
    pub fn pending(&self) -> usize {
        self.inbox.len()
    }
}

impl Transport for MemoryTransport {
    fn send(&mut self, to: PlayerId, message: Message) {
        self.outbox.push_back((to, message));
    }

    fn receive(&mut self) -> Option<(PlayerId, Message)> {
        self.inbox.pop_front()
    }
}

/// Moves every message `from` sent to `to` into `to`'s inbox.
///
/// Messages addressed to other peers are discarded by this two-peer helper;
/// a multi-peer driver would route each message to its addressee instead.
pub fn pump(from: &mut MemoryTransport, to: &mut MemoryTransport) {
    let source = from.local;
    let target = to.local;
    for (to_player, message) in from.take_outbox() {
        if to_player == target {
            to.deliver(source, message);
        }
    }
}
