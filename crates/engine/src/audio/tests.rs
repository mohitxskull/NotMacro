use std::collections::VecDeque;
use std::sync::atomic::AtomicU32;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::Arc;

use super::bus::SharedBusGains;
use super::system::{CHANNEL_CAPACITY, MAX_PENDING};
use super::*;

/// An `Audio` with no device, optionally wired to a test receiver.
fn test_audio(tx: Option<SyncSender<AudioEvent>>) -> Audio {
    Audio {
        pending: VecDeque::new(),
        tx,
        listener_x: Arc::new(AtomicU32::new(0.0f32.to_bits())),
        listener_y: Arc::new(AtomicU32::new(0.0f32.to_bits())),
        bus_gains: Arc::new(SharedBusGains::new()),
        ambience: Arc::new(AtomicU32::new(0)),
        stream: None,
    }
}

fn drain(rx: &Receiver<AudioEvent>) -> Vec<AudioEvent> {
    rx.try_iter().collect()
}

#[test]
fn queued_events_are_flushed_in_order_and_cleared() {
    let (tx, rx) = mpsc::sync_channel(CHANNEL_CAPACITY);
    let mut audio = test_audio(Some(tx));

    audio.play_sfx(sfx::ZAP, 1.0, 2.0);
    audio.play_blip(3.0, 4.0);
    audio.play_sfx_on(AudioBus::Ambient, sfx::BURST, 5.0, 6.0);
    assert_eq!(audio.pending.len(), 3);

    audio.update();
    assert!(audio.pending.is_empty());

    let events = drain(&rx);
    assert_eq!(events.len(), 3);
    assert_eq!((events[0].kind, events[0].bus), (sfx::ZAP, AudioBus::Sfx));
    assert_eq!((events[1].kind, events[1].bus), (sfx::BLIP, AudioBus::Ui));
    assert_eq!(
        (events[2].kind, events[2].bus),
        (sfx::BURST, AudioBus::Ambient)
    );
    assert_eq!((events[2].x, events[2].y), (5.0, 6.0));

    // A second update with nothing queued forwards nothing.
    audio.update();
    assert!(drain(&rx).is_empty());
}

#[test]
fn priority_is_clamped_when_queued() {
    let mut audio = test_audio(None);
    audio.play_sfx_with_priority(sfx::IMPACT, 0.0, 0.0, u8::MAX);
    assert_eq!(
        audio.pending.back().expect("event queued").priority,
        priority::MAX
    );
}

#[test]
fn update_discards_events_without_a_receiver() {
    // No device: `tx` is `None`, so events are dropped instead of piling up.
    let mut audio = test_audio(None);
    audio.play_sfx(sfx::FALLING, 0.0, 0.0);
    audio.update();
    assert!(audio.pending.is_empty());

    // Receiver already gone: `send` fails, the rest is dropped, no panic.
    let (tx, rx) = mpsc::sync_channel(CHANNEL_CAPACITY);
    let mut audio = test_audio(Some(tx));
    drop(rx);
    audio.play_sfx(sfx::FALLING, 0.0, 0.0);
    audio.play_sfx(sfx::ZAP, 0.0, 0.0);
    audio.update();
    assert!(audio.pending.is_empty());
    // The dead sender is torn down, so nothing is accepted afterwards.
    assert!(audio.tx.is_none(), "a disconnected sender must be dropped");
}

#[test]
fn the_staging_queue_is_bounded() {
    let mut audio = test_audio(None);
    for _ in 0..(MAX_PENDING + 10) {
        audio.play_sfx(sfx::ZAP, 0.0, 0.0);
    }
    assert_eq!(
        audio.pending.len(),
        MAX_PENDING,
        "the backlog must be capped"
    );
}

#[test]
fn a_stalled_callback_cannot_grow_the_channel() {
    // Receiver alive but nothing drains it: the bounded channel fills and the
    // remaining staged events are dropped instead of blocking or growing.
    let (tx, _rx) = mpsc::sync_channel(4);
    let mut audio = test_audio(Some(tx));
    for _ in 0..10 {
        audio.play_sfx(sfx::ZAP, 0.0, 0.0);
    }
    audio.update(); // must not block
    assert!(audio.pending.is_empty());
    assert!(audio.tx.is_some(), "a live receiver keeps the sender");
}
