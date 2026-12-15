//! Length-prefixed framing for the TCP lockstep transport.
//!
//! Every frame is a `u32` little-endian body length followed by the body. The
//! body is written with the engine's [`ByteWriter`] so the wire format shares
//! one integer codec with saves and replays. A body is either a handshake
//! (`Hello`) or one lockstep [`Message`].

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::lockstep::{Message, PlayerId};
use crate::persistence::{ByteReader, ByteWriter, PersistenceError};

/// Largest accepted frame body. Input payloads are game-defined, so this is
/// generous but still bounds a malicious or corrupted length prefix.
pub(crate) const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

const HELLO: u8 = 0;
const INPUT: u8 = 1;
const CHECKSUM: u8 = 2;

/// Writes the handshake announcing `local` and its connection `sequence`.
///
/// The sequence is monotonic per sender, so the receiver can order a
/// reconnecting peer's connections even if the OS delivers them out of order.
pub(crate) fn write_hello(
    stream: &mut TcpStream,
    local: PlayerId,
    sequence: u64,
) -> io::Result<()> {
    let mut body = Vec::new();
    let mut writer = ByteWriter::new(&mut body);
    writer.u8(HELLO);
    writer.u16(local.get());
    writer.u64(sequence);
    write_frame(stream, &body)
}

/// Reads the peer's handshake and returns its player id and sequence.
///
/// Uses the blocking path: the caller sets a handshake read timeout, and any
/// timeout aborts the connection (there is no in-progress frame to preserve).
pub(crate) fn read_hello(stream: &mut TcpStream) -> io::Result<(PlayerId, u64)> {
    let body = read_frame_once(stream)?;
    let mut reader = ByteReader::new(&body);
    let tag = codec(reader.u8())?;
    if tag != HELLO {
        return Err(protocol("expected a hello frame"));
    }
    let player = codec(reader.u16())?;
    let sequence = codec(reader.u64())?;
    codec(reader.finish())?;
    Ok((PlayerId::new(player), sequence))
}

/// Writes one lockstep message.
pub(crate) fn write_message(stream: &mut TcpStream, message: &Message) -> io::Result<()> {
    let mut body = Vec::new();
    {
        let mut writer = ByteWriter::new(&mut body);
        match message {
            Message::Input {
                tick,
                player,
                payload,
            } => {
                writer.u8(INPUT);
                writer.u64(*tick);
                writer.u16(player.get());
                codec(writer.bytes(payload))?;
            }
            Message::Checksum { tick, checksum } => {
                writer.u8(CHECKSUM);
                writer.u64(*tick);
                writer.u64(*checksum);
            }
        }
    }
    write_frame(stream, &body)
}

/// Reads one lockstep message. Unknown tags are a protocol error.
///
/// `shutdown` is polled between short reads so a blocked reader can exit
/// promptly instead of waiting for the OS to unblock the socket.
pub(crate) fn read_message(
    stream: &mut TcpStream,
    shutdown: &AtomicBool,
    buffer: &mut Vec<u8>,
) -> io::Result<Message> {
    read_frame_into(stream, shutdown, buffer)?;
    let mut reader = ByteReader::new(buffer);
    let tag = codec(reader.u8())?;
    let message = match tag {
        INPUT => {
            let tick = codec(reader.u64())?;
            let player = PlayerId::new(codec(reader.u16())?);
            let payload = codec(reader.bytes())?.to_vec();
            Message::Input {
                tick,
                player,
                payload,
            }
        }
        CHECKSUM => Message::Checksum {
            tick: codec(reader.u64())?,
            checksum: codec(reader.u64())?,
        },
        other => return Err(protocol(&format!("unknown message tag {other}"))),
    };
    codec(reader.finish())?;
    Ok(message)
}

fn write_frame(stream: &mut TcpStream, body: &[u8]) -> io::Result<()> {
    if body.is_empty() || body.len() > MAX_FRAME_BYTES {
        return Err(protocol("invalid outgoing frame length"));
    }
    let mut frame = Vec::with_capacity(4 + body.len());
    {
        let mut writer = ByteWriter::new(&mut frame);
        writer.u32(body.len() as u32);
        writer.raw(body);
    }
    stream.write_all(&frame)?;
    stream.flush()
}

/// Reads one frame with blocking `read_exact` (handshake path).
fn read_frame_once(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut length = [0u8; 4];
    stream.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length) as usize;
    if length == 0 || length > MAX_FRAME_BYTES {
        return Err(protocol("invalid incoming frame length"));
    }
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body)?;
    Ok(body)
}

/// Reads one frame into `buffer`, reusing its capacity across messages.
fn read_frame_into(
    stream: &mut TcpStream,
    shutdown: &AtomicBool,
    buffer: &mut Vec<u8>,
) -> io::Result<()> {
    let mut length = [0u8; 4];
    read_exact_polling(stream, &mut length, shutdown)?;
    let length = u32::from_le_bytes(length) as usize;
    if length == 0 || length > MAX_FRAME_BYTES {
        return Err(protocol("invalid incoming frame length"));
    }
    buffer.clear();
    buffer.resize(length, 0);
    read_exact_polling(stream, buffer, shutdown)
}

/// Fills `buffer` completely, retrying through read timeouts.
///
/// The socket has a short read timeout, so a read can return
/// `WouldBlock`/`TimedOut` between bytes; that is not an error and the partially
/// filled buffer is kept. Returns an error once shutdown is requested or the
/// peer closes.
fn read_exact_polling(
    stream: &mut TcpStream,
    buffer: &mut [u8],
    shutdown: &AtomicBool,
) -> io::Result<()> {
    let mut filled = 0;
    while filled < buffer.len() {
        if shutdown.load(Ordering::Relaxed) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "transport shut down",
            ));
        }
        match stream.read(&mut buffer[filled..]) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "peer closed the connection",
                ))
            }
            Ok(read) => filled += read,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Maps a persistence codec error onto `io::Error`.
fn codec<T>(result: Result<T, PersistenceError>) -> io::Result<T> {
    result.map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))
}

fn protocol(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}
