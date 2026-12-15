//! Property-based integration tests over the public engine API.
//!
//! `proptest` generates the inputs and shrinks a failing case to a minimal
//! counterexample, so a regression report is directly reproducible.

use std::collections::BTreeMap;

use notmacro_engine::prelude::{
    ByteReader, ByteWriter, Cadence, Replay, ReplayRecorder, SaveFile, SectionedSave, Simulation,
};
use proptest::prelude::*;

proptest! {
    #[test]
    fn sectioned_save_round_trips(
        sections in prop::collection::vec((any::<u32>(), prop::collection::vec(any::<u8>(), 0..64)), 0..9),
        seed in any::<u64>(),
        tick in any::<u64>(),
    ) {
        let mut save = SectionedSave::new(seed, tick);
        let mut expected = BTreeMap::new();
        for (key, payload) in sections {
            save.insert(key, payload.clone());
            expected.insert(key, payload);
        }

        let decoded = SectionedSave::from_bytes(&save.to_bytes().expect("encode"))
            .expect("decode");
        prop_assert_eq!(&decoded, &save);
        for (key, payload) in &expected {
            prop_assert_eq!(decoded.get(*key), Some(payload.as_slice()));
        }
    }

    #[test]
    fn save_file_round_trips(
        seed in any::<u64>(),
        tick in any::<u64>(),
        payload in prop::collection::vec(any::<u8>(), 0..256),
    ) {
        let save = SaveFile::new(seed, tick, payload);
        let decoded = SaveFile::from_bytes(&save.to_bytes().expect("encode"))
            .expect("decode");
        prop_assert_eq!(decoded, save);
    }

    #[test]
    fn byte_codec_round_trips_every_scalar(
        u8v in any::<u8>(),
        u16v in any::<u16>(),
        u32v in any::<u32>(),
        i32v in any::<i32>(),
        u64v in any::<u64>(),
        u128v in any::<u128>(),
        magic in any::<[u8; 4]>(),
        payload in prop::collection::vec(any::<u8>(), 0..64),
    ) {
        let mut out = Vec::new();
        {
            let mut writer = ByteWriter::new(&mut out);
            writer.u8(u8v);
            writer.u16(u16v);
            writer.u32(u32v);
            writer.i32(i32v);
            writer.u64(u64v);
            writer.u128(u128v);
            writer.magic(magic);
            writer.bytes(&payload).expect("payload length fits in u32");
        }

        let mut reader = ByteReader::new(&out);
        prop_assert_eq!(reader.u8(), Ok(u8v));
        prop_assert_eq!(reader.u16(), Ok(u16v));
        prop_assert_eq!(reader.u32(), Ok(u32v));
        prop_assert_eq!(reader.i32(), Ok(i32v));
        prop_assert_eq!(reader.u64(), Ok(u64v));
        prop_assert_eq!(reader.u128(), Ok(u128v));
        prop_assert_eq!(reader.magic(magic), Ok(()));
        prop_assert_eq!(reader.bytes(), Ok(payload.as_slice()));
        prop_assert!(reader.is_empty());
        prop_assert_eq!(reader.finish(), Ok(()));

        // A reader that stops early must reject the remaining bytes.
        let mut trailing = out.clone();
        trailing.push(0);
        let mut reader = ByteReader::new(&trailing);
        reader.take(out.len()).expect("all encoded bytes");
        prop_assert!(reader.finish().is_err());
    }

    #[test]
    fn simulation_snapshot_restores_the_stream_and_clock(
        seed in any::<u64>(),
        draws_before in 0usize..20,
        steps in 0usize..5,
        millis in 0u32..250,
    ) {
        let mut sim = Simulation::new(seed);
        for _ in 0..draws_before {
            sim.next_u32();
        }
        for _ in 0..steps {
            sim.step_due_ticks(f64::from(millis) / 1000.0);
        }

        let mut bytes = Vec::new();
        sim.snapshot(&mut bytes);
        let expected_tick = sim.tick;
        let expected: Vec<u32> = (0..8).map(|_| sim.next_u32()).collect();

        // Diverge in both the stream and the clock, then restore.
        for _ in 0..17 {
            sim.next_u32();
        }
        sim.step_due_ticks(1.0);
        sim.restore(&bytes).expect("valid snapshot");
        prop_assert_eq!(sim.tick, expected_tick);
        let actual: Vec<u32> = (0..8).map(|_| sim.next_u32()).collect();
        prop_assert_eq!(actual, expected);

        // Every truncation of a valid snapshot is rejected.
        for len in 0..bytes.len() {
            let mut probe = Simulation::new(1);
            prop_assert!(probe.restore(&bytes[..len]).is_err(), "prefix of {} bytes", len);
        }
    }

    #[test]
    fn cadence_covers_each_entity_once_per_period(period in 1u32..33, entity in any::<u64>()) {
        let cadence = Cadence::new(period);
        let due = (0..u64::from(period))
            .filter(|&tick| cadence.is_due(tick, entity))
            .count();
        prop_assert_eq!(due, 1);
    }

    #[test]
    fn replay_round_trips_and_stays_ordered(
        commands in prop::collection::vec((0u64..50, prop::collection::vec(any::<u8>(), 0..32)), 0..20),
        seed in any::<u64>(),
    ) {
        let mut recorder = ReplayRecorder::new(seed);
        for (tick, payload) in commands {
            recorder.record_command(tick, payload);
        }
        let replay = recorder.finish();
        let decoded = Replay::from_bytes(&replay.to_bytes().expect("encode"))
            .expect("decode");
        prop_assert_eq!(&decoded, &replay);

        let ticks: Vec<u64> = replay.commands().iter().map(|(tick, _)| *tick).collect();
        let mut sorted = ticks.clone();
        sorted.sort_unstable();
        prop_assert_eq!(ticks, sorted);
    }
}
