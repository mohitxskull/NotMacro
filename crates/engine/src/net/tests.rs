//! Loopback coverage for the TCP lockstep transport.

use std::thread::sleep;
use std::time::{Duration, Instant};

use super::*;

fn pair() -> (TcpTransport, TcpTransport) {
    let mut a = TcpTransport::bind(PlayerId::new(0)).unwrap();
    let mut b = TcpTransport::bind(PlayerId::new(1)).unwrap();
    a.connect(b.local(), b.local_addr().unwrap()).unwrap();
    b.connect(a.local(), a.local_addr().unwrap()).unwrap();
    assert_eq!(a.accept_pending().unwrap(), 1);
    assert_eq!(b.accept_pending().unwrap(), 1);
    (a, b)
}

fn recv(transport: &mut TcpTransport, timeout: Duration) -> Option<(PlayerId, Message)> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(message) = transport.receive() {
            return Some(message);
        }
        if Instant::now() >= deadline {
            return None;
        }
        sleep(Duration::from_millis(1));
    }
}

const TIMEOUT: Duration = Duration::from_secs(5);

#[test]
fn loopback_exchanges_inputs_in_both_directions() {
    let (mut a, mut b) = pair();
    let from_a = Message::input(7, a.local(), vec![1, 2, 3]);
    let from_b = Message::input(7, b.local(), vec![9, 9]);
    a.send(b.local(), from_a.clone());
    b.send(a.local(), from_b.clone());

    assert_eq!(recv(&mut b, TIMEOUT), Some((a.local(), from_a)));
    assert_eq!(recv(&mut a, TIMEOUT), Some((b.local(), from_b)));
    // A short grace period, not the full timeout: prove nothing else arrives
    // without making the suite wait for it.
    let quiet = Duration::from_millis(100);
    assert_eq!(recv(&mut a, quiet), None, "nothing else arrives");
    assert_eq!(recv(&mut b, quiet), None);
}

#[test]
fn checksums_and_large_payloads_round_trip() {
    let (mut a, mut b) = pair();
    let big = Message::input(42, a.local(), vec![0xAB; 100_000]);
    let checksum = Message::checksum(42, 0xdead_beef);
    a.send(b.local(), big.clone());
    a.send(b.local(), checksum.clone());

    assert_eq!(recv(&mut b, TIMEOUT), Some((a.local(), big)));
    assert_eq!(recv(&mut b, TIMEOUT), Some((a.local(), checksum)));
}

#[test]
fn reconnecting_peer_stays_in_order() {
    let mut a = TcpTransport::bind(PlayerId::new(0)).unwrap();
    let mut b = TcpTransport::bind(PlayerId::new(1)).unwrap();
    let address = b.local_addr().unwrap();

    a.connect(b.local(), address).unwrap();
    b.accept_pending().unwrap();
    // Queue enough work on the first connection that its reader is very
    // unlikely to finish before the replacement connection is accepted.
    const OLD: u64 = 128;
    for tick in 0..OLD {
        a.send(
            b.local(),
            Message::input(tick, a.local(), vec![tick as u8; 4096]),
        );
    }
    a.connect(b.local(), address).unwrap();
    b.accept_pending().unwrap();
    for tick in OLD..OLD + 8 {
        a.send(b.local(), Message::input(tick, a.local(), vec![tick as u8]));
    }

    for tick in 0..OLD + 8 {
        let (from, message) = recv(&mut b, TIMEOUT).expect("message arrives");
        assert_eq!(from, a.local());
        assert_eq!(
            message.tick(),
            tick,
            "the old connection must drain before the new generation delivers"
        );
    }
}

#[test]
fn messages_sent_before_connect_are_flushed() {
    let mut a = TcpTransport::bind(PlayerId::new(0)).unwrap();
    let mut b = TcpTransport::bind(PlayerId::new(1)).unwrap();
    let queued = Message::input(1, a.local(), vec![7]);
    a.send(b.local(), queued.clone());
    assert_eq!(a.pending(), 1, "queued until the peer is connected");

    a.connect(b.local(), b.local_addr().unwrap()).unwrap();
    b.accept_pending().unwrap();
    assert_eq!(recv(&mut b, TIMEOUT), Some((a.local(), queued)));
}

#[test]
fn shutdown_is_clean_and_idempotent() {
    let (mut a, mut b) = pair();
    a.shutdown();
    a.shutdown();
    assert_eq!(a.receive(), None);
    assert_eq!(a.pending(), 0);
    b.shutdown();
}
