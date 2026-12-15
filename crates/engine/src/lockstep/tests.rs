//! Whole-module tests for the lockstep session layer.

use crate::persistence::{ByteReader, ByteWriter, PersistenceError, Snapshot};
use crate::sim::{Simulation, StateHash};

use super::{
    pump, FrameInputs, LockstepError, MemoryTransport, Message, PlayerId, RollbackSession,
    SessionConfig, SessionState, SyncTestSession, Transport,
};

/// A small deterministic world that owns a `Simulation` plus game state.
struct TestWorld {
    simulation: Simulation,
    value: u64,
    slots: Vec<i32>,
}

impl TestWorld {
    fn new(seed: u64) -> Self {
        Self {
            simulation: Simulation::new(seed),
            value: 0,
            slots: vec![0; 2],
        }
    }
}

impl Snapshot for TestWorld {
    fn snapshot(&self, out: &mut Vec<u8>) {
        let mut simulation = Vec::new();
        self.simulation.snapshot(&mut simulation);
        let mut writer = ByteWriter::new(out);
        writer.bytes(&simulation).expect("simulation snapshot fits");
        writer.u64(self.value);
        writer.len_u32(self.slots.len()).expect("slot count fits");
        for slot in &self.slots {
            writer.i32(*slot);
        }
    }

    fn restore(&mut self, bytes: &[u8]) -> Result<(), PersistenceError> {
        let mut reader = ByteReader::new(bytes);
        self.simulation.restore(reader.bytes()?)?;
        self.value = reader.u64()?;
        let count = reader.u32()? as usize;
        self.slots.clear();
        for _ in 0..count {
            self.slots.push(reader.i32()?);
        }
        if !reader.is_empty() {
            return Err(PersistenceError::TrailingBytes);
        }
        Ok(())
    }
}

impl SessionState for TestWorld {
    fn step(&mut self, _tick: u64, inputs: &FrameInputs) {
        self.simulation.force_tick();
        let jitter = i32::try_from(self.simulation.next_u32() % 5).unwrap_or(0);
        for (player, payload) in inputs.iter() {
            let delta = i32::from(payload.first().copied().unwrap_or(0));
            if let Some(slot) = self.slots.get_mut(player.index()) {
                *slot = slot.wrapping_add(delta).wrapping_add(jitter);
            }
        }
        self.value = self.value.wrapping_add(1);
    }

    fn checksum(&self) -> u64 {
        let mut hash = StateHash::new();
        hash.add_u64(self.simulation.rng_state_fingerprint());
        hash.add_u64(self.value);
        for slot in &self.slots {
            hash.add_i32(*slot);
        }
        hash.finish()
    }
}

fn config(local: u16) -> SessionConfig {
    SessionConfig::new(PlayerId::new(local), [PlayerId::new(0), PlayerId::new(1)])
        .with_ring_capacity(16)
}

#[test]
fn rollback_reproduces_identical_checksums() {
    let mut early = RollbackSession::new(TestWorld::new(7), config(0)).unwrap();
    let mut late = RollbackSession::new(TestWorld::new(7), config(1)).unwrap();

    for tick in 0..12u64 {
        let local0 = [u8::try_from(tick % 3).unwrap()];
        let local1 = [u8::try_from((tick + 1) % 3).unwrap()];

        early.submit_local(tick, local0).unwrap();
        early.submit_remote(tick, PlayerId::new(1), local1).unwrap();
        early.advance().unwrap();

        late.submit_local(tick, local1).unwrap();
        late.advance().unwrap();
        // Deliver the other player's input after the tick was predicted.
        late.submit_remote(tick, PlayerId::new(0), local0).unwrap();

        assert_eq!(
            early.checksum_at(tick),
            late.checksum_at(tick),
            "tick {tick} must match after rollback"
        );
    }

    assert!(late.rollbacks() > 0, "the late peer must have rolled back");
    assert_eq!(early.checksum(), late.checksum());
}

#[test]
fn desync_is_detected_across_peers() {
    let a = RollbackSession::new(TestWorld::new(1), config(0)).unwrap();
    let mut b_world = TestWorld::new(1);
    b_world.value = 1; // deliberate divergence
    let b = RollbackSession::new(b_world, config(0)).unwrap();

    let mut sync = SyncTestSession::new(vec![a, b], 4).unwrap();
    let error = sync.advance().unwrap_err();
    assert!(matches!(error, LockstepError::Desync { tick: 0, .. }));
}

#[test]
fn sync_test_converges_after_late_inputs() {
    let mut a = RollbackSession::new(TestWorld::new(3), config(0)).unwrap();
    let mut b = RollbackSession::new(TestWorld::new(3), config(1)).unwrap();

    a.submit_local_next([1u8]).unwrap();
    b.submit_local_next([2u8]).unwrap();
    a.advance().unwrap();
    b.advance().unwrap();

    // Late delivery to both peers: each rolls back tick 0.
    a.submit_remote(0, PlayerId::new(1), [2u8]).unwrap();
    b.submit_remote(0, PlayerId::new(0), [1u8]).unwrap();

    assert_eq!(a.checksum_at(0), b.checksum_at(0));
    assert!(a.rollbacks() > 0 && b.rollbacks() > 0);
}

#[test]
fn rollback_beyond_the_ring_is_reported() {
    let mut session =
        RollbackSession::new(TestWorld::new(5), config(0).with_ring_capacity(2)).unwrap();
    for tick in 0..5u64 {
        session.submit_local(tick, [1u8]).unwrap();
        session.advance().unwrap();
    }
    let error = session
        .submit_remote(0, PlayerId::new(1), [2u8])
        .unwrap_err();
    assert!(matches!(
        error,
        LockstepError::RollbackTooFar { tick: 0, .. }
    ));
}

#[test]
fn memory_transport_round_trips_messages() {
    let mut a = MemoryTransport::new(PlayerId::new(0));
    let mut b = MemoryTransport::new(PlayerId::new(1));
    a.send(PlayerId::new(1), Message::input(4, PlayerId::new(0), [9u8]));
    pump(&mut a, &mut b);
    assert_eq!(
        b.receive(),
        Some((PlayerId::new(0), Message::input(4, PlayerId::new(0), [9u8])))
    );
    assert_eq!(b.receive(), None);
}
