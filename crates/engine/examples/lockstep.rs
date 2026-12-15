//! Headless lockstep/rollback demo: two peers exchange inputs late, roll back,
//! and converge on the same checksums.
//!
//! ```text
//! cargo run --example lockstep -p notmacro-engine
//! ```

use notmacro_engine::prelude::{
    ByteReader, ByteWriter, FrameInputs, LockstepError, MemoryTransport, Message, PersistenceError,
    PlayerId, RollbackSession, SessionConfig, SessionState, Simulation, Snapshot, StateHash,
    Transport,
};

/// A tiny deterministic world: a simulation RNG plus one counter per player.
struct DemoWorld {
    simulation: Simulation,
    counters: Vec<i64>,
}

impl DemoWorld {
    fn new(seed: u64, players: usize) -> Self {
        Self {
            simulation: Simulation::new(seed),
            counters: vec![0; players],
        }
    }
}

impl Snapshot for DemoWorld {
    fn snapshot(&self, out: &mut Vec<u8>) {
        let mut simulation = Vec::new();
        self.simulation.snapshot(&mut simulation);
        let mut writer = ByteWriter::new(out);
        writer.bytes(&simulation).expect("simulation snapshot fits");
        writer
            .len_u32(self.counters.len())
            .expect("counter count fits");
        for counter in &self.counters {
            writer.u64(*counter as u64);
        }
    }

    fn restore(&mut self, bytes: &[u8]) -> Result<(), PersistenceError> {
        let mut reader = ByteReader::new(bytes);
        self.simulation.restore(reader.bytes()?)?;
        let count = reader.u32()? as usize;
        self.counters.clear();
        for _ in 0..count {
            self.counters.push(reader.u64()? as i64);
        }
        if !reader.is_empty() {
            return Err(PersistenceError::TrailingBytes);
        }
        Ok(())
    }
}

impl SessionState for DemoWorld {
    fn step(&mut self, _tick: u64, inputs: &FrameInputs) {
        self.simulation.force_tick();
        let jitter = i64::from(self.simulation.next_u32() % 4);
        for (player, payload) in inputs.iter() {
            let delta = i64::from(payload.first().copied().unwrap_or(0));
            if let Some(counter) = self.counters.get_mut(player.index()) {
                *counter = counter.wrapping_add(delta).wrapping_add(jitter);
            }
        }
    }

    fn checksum(&self) -> u64 {
        let mut hash = StateHash::new();
        hash.add_u64(self.simulation.rng_state_fingerprint());
        for counter in &self.counters {
            hash.add_i64(*counter);
        }
        hash.finish()
    }
}

fn main() -> Result<(), LockstepError> {
    let players = [PlayerId::new(0), PlayerId::new(1)];
    let mut peers = [
        RollbackSession::new(
            DemoWorld::new(11, 2),
            SessionConfig::new(players[0], players),
        )?,
        RollbackSession::new(
            DemoWorld::new(11, 2),
            SessionConfig::new(players[1], players),
        )?,
    ];
    let mut transports = [
        MemoryTransport::new(players[0]),
        MemoryTransport::new(players[1]),
    ];

    for tick in 0..8u64 {
        for (index, peer) in peers.iter_mut().enumerate() {
            let input = [u8::try_from(tick % 5 + index as u64).unwrap_or(0)];
            peer.submit_local(tick, input)?;
            transports[index].send(
                players[1 - index],
                Message::input(tick, players[index], input),
            );
            peer.advance()?;
        }

        // Deliver inputs after the tick was predicted: both peers roll back.
        for index in 0..2 {
            let other = 1 - index;
            let outbox: Vec<_> = transports[index].take_outbox().collect();
            for (to, message) in outbox {
                if to == players[other] {
                    transports[other].deliver(players[index], message);
                }
            }
        }
        for (index, peer) in peers.iter_mut().enumerate() {
            peer.consume_transport(&mut transports[index])?;
        }
    }

    for (index, peer) in peers.iter().enumerate() {
        println!(
            "peer {index}: tick {} rollbacks {} checksum {:#018x}",
            peer.current_tick(),
            peer.rollbacks(),
            peer.checksum()
        );
    }
    assert_eq!(peers[0].checksum(), peers[1].checksum());
    println!("lockstep demo: peers converged");
    Ok(())
}
