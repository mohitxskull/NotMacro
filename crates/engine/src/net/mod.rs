//! TCP transport for the lockstep layer.
//!
//! [`TcpTransport`] implements [`crate::lockstep::Transport`] over
//! `std::net::TcpStream`, with length-prefixed framing built on the engine's
//! [`ByteWriter`](crate::persistence::ByteWriter)/[`ByteReader`](crate::persistence::ByteReader).
//! No new dependency is pulled in, so there is no feature gate: `std::net` is
//! part of `std`.
//!
//! # Reliability and ordering
//!
//! Lockstep requires every [`Message::Input`] to arrive, in per-sender order
//! (losing one stalls the confirmed timeline forever); checksums are advisory.
//! TCP already gives reliable, ordered delivery per connection, so this
//! transport maps one connection per direction to one peer:
//!
//! - Each peer binds a listener and [`TcpTransport::connect`]s to each other
//!   peer's address, writing a hello frame that identifies the sender.
//! - [`TcpTransport::accept_pending`] must be called to accept inbound
//!   connections and spawn their reader threads.
//! - Frames are a `u32` length plus a tagged body (hello, input or checksum);
//!   the length is bounded, so a corrupt prefix cannot allocate unbounded
//!   memory.
//!
//! Delivery to a peer that is not connected yet is queued in an outbox and
//! retried on every send/receive/connect. Messages are never reordered, but a
//! link error drops the queued messages for that peer (the session then stalls
//! rather than silently diverging) - `Transport::send` has no error channel.
//!
//! # Threading
//!
//! Sending is synchronous on the caller's thread. Receiving is thread-backed:
//! one reader thread per accepted connection decodes frames into a shared
//! inbox, and [`Transport::receive`] is a non-blocking pop. [`TcpTransport::shutdown`]
//! closes every socket and joins the readers; `Drop` does the same.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::lockstep::{Message, PlayerId, Transport};

mod frame;

#[cfg(test)]
mod tests;

/// How long an accepted connection may take to send its hello frame.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// Read timeout on established connections.
///
/// The reader thread polls this often (keeping any partially read frame), so
/// it notices shutdown promptly instead of waiting for the OS to unblock it.
const READ_POLL: Duration = Duration::from_millis(100);

/// State shared with the reader threads.
struct Shared {
    inbox: Mutex<VecDeque<(PlayerId, Message)>>,
    shutdown: AtomicBool,
}

impl Shared {
    fn push(&self, from: PlayerId, message: Message) {
        let mut inbox = self
            .inbox
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        inbox.push_back((from, message));
    }
}

/// A TCP lockstep transport endpoint for one [`PlayerId`].
///
/// See the module documentation for the reliability contract and threading
/// model.
pub struct TcpTransport {
    local: PlayerId,
    listener: TcpListener,
    outbound: HashMap<PlayerId, TcpStream>,
    inbound: HashMap<PlayerId, TcpStream>,
    outbox: VecDeque<(PlayerId, Message)>,
    readers: Vec<JoinHandle<()>>,
    shared: Arc<Shared>,
}

impl TcpTransport {
    /// Binds a listener on an ephemeral loopback port.
    pub fn bind(local: PlayerId) -> io::Result<Self> {
        Self::bind_addr(local, ("127.0.0.1", 0))
    }

    /// Binds a listener on `address`.
    pub fn bind_addr(local: PlayerId, address: impl ToSocketAddrs) -> io::Result<Self> {
        let listener = TcpListener::bind(address)?;
        // Accepts are explicit (`accept_pending`), so the listener never blocks.
        listener.set_nonblocking(true)?;
        Ok(Self {
            local,
            listener,
            outbound: HashMap::new(),
            inbound: HashMap::new(),
            outbox: VecDeque::new(),
            readers: Vec::new(),
            shared: Arc::new(Shared {
                inbox: Mutex::new(VecDeque::new()),
                shutdown: AtomicBool::new(false),
            }),
        })
    }

    /// This endpoint's player.
    pub fn local(&self) -> PlayerId {
        self.local
    }

    /// The address other peers connect to.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Opens the outbound connection to `peer` and announces this endpoint.
    ///
    /// Blocks only for the TCP handshake (loopback/LAN); sending afterwards is
    /// synchronous and messages queued for `peer` before this call are flushed.
    pub fn connect(&mut self, peer: PlayerId, address: impl ToSocketAddrs) -> io::Result<()> {
        let mut stream = TcpStream::connect(address)?;
        stream.set_nodelay(true)?;
        frame::write_hello(&mut stream, self.local)?;
        self.outbound.insert(peer, stream);
        self.flush_outbox();
        Ok(())
    }

    /// Accepts every pending inbound connection and starts its reader thread.
    ///
    /// Returns how many connections were accepted. The handshake identifies
    /// the remote [`PlayerId`]; a second connection from the same peer replaces
    /// the first.
    pub fn accept_pending(&mut self) -> io::Result<usize> {
        let mut accepted = 0;
        loop {
            match self.listener.accept() {
                Ok((stream, _address)) => {
                    self.accept_one(stream)?;
                    accepted += 1;
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(error),
            }
        }
        Ok(accepted)
    }

    fn accept_one(&mut self, mut stream: TcpStream) -> io::Result<()> {
        stream.set_nonblocking(false)?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
        let sender = frame::read_hello(&mut stream)?;
        stream.set_read_timeout(Some(READ_POLL))?;

        let reader = stream.try_clone()?;
        if let Some(old) = self.inbound.insert(sender, stream) {
            let _ = old.shutdown(Shutdown::Both);
        }
        let shared = Arc::clone(&self.shared);
        let handle = thread::Builder::new()
            .name(format!("lockstep-tcp-{}", sender.get()))
            .spawn(move || reader_loop(reader, sender, shared))?;
        self.readers.push(handle);
        Ok(())
    }

    /// Queued messages: outbox entries not yet sent plus undrained inbox.
    pub fn pending(&self) -> usize {
        let inbox = self
            .shared
            .inbox
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        inbox.len() + self.outbox.len()
    }

    /// Closes every connection and joins the reader threads.
    ///
    /// Idempotent; also called by `Drop`.
    pub fn shutdown(&mut self) {
        self.shared.shutdown.store(true, Ordering::SeqCst);
        for stream in self.inbound.values() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        for handle in self.readers.drain(..) {
            let _ = handle.join();
        }
        self.inbound.clear();
        self.outbound.clear();
        self.outbox.clear();
    }

    /// Writes queued messages whose peer is connected, keeping the rest.
    fn flush_outbox(&mut self) {
        if self.outbox.is_empty() {
            return;
        }
        let Self {
            outbox, outbound, ..
        } = self;
        let mut pending = VecDeque::with_capacity(outbox.len());
        while let Some((to, message)) = outbox.pop_front() {
            match outbound.get_mut(&to) {
                Some(stream) => {
                    // A broken link drops the message: `Transport::send` cannot
                    // report an error, and the session will stall on the
                    // missing input rather than diverge silently.
                    let _ = frame::write_message(stream, &message);
                }
                None => pending.push_back((to, message)),
            }
        }
        *outbox = pending;
    }
}

impl Drop for TcpTransport {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Transport for TcpTransport {
    fn send(&mut self, to: PlayerId, message: Message) {
        self.outbox.push_back((to, message));
        self.flush_outbox();
    }

    fn receive(&mut self) -> Option<(PlayerId, Message)> {
        self.flush_outbox();
        let mut inbox = self
            .shared
            .inbox
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        inbox.pop_front()
    }
}

/// Decodes frames from one connection until EOF, error or shutdown.
fn reader_loop(mut stream: TcpStream, sender: PlayerId, shared: Arc<Shared>) {
    while !shared.shutdown.load(Ordering::Relaxed) {
        match frame::read_message(&mut stream, &shared.shutdown) {
            Ok(message) => shared.push(sender, message),
            Err(_) => break,
        }
    }
}
