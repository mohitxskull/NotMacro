//! Reader thread for one inbound TCP connection.

use std::net::TcpStream;
use std::sync::Arc;

use crate::lockstep::PlayerId;

use super::connection::Shared;
use super::frame;

/// Decodes frames from one connection until EOF, error, shutdown or eviction.
///
/// The connection's generation is closed on exit, which lets the next
/// generation of the same sender start delivering.
pub(super) fn reader_loop(
    mut stream: TcpStream,
    sender: PlayerId,
    generation: u64,
    shared: Arc<Shared>,
) {
    // Reused across messages so frame bodies do not allocate per message.
    let mut buffer = Vec::new();
    while !shared.should_stop(sender, generation) {
        match frame::read_message(&mut stream, shared.shutdown_flag(), &mut buffer) {
            Ok(message) => shared.push(sender, generation, message),
            Err(_) => break,
        }
    }
    shared.close(sender, generation);
}
