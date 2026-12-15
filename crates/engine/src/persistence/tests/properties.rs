//! Property tests for the container codecs.

use super::*;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn arbitrary_bytes_never_panic(
        bytes in proptest::collection::vec(any::<u8>(), 0..2048)
    ) {
        let _ = SaveFile::from_bytes(&bytes);
        let _ = Replay::from_bytes(&bytes);
        let _ = SectionedSave::from_bytes(&bytes);
        let _ = SectionedReader::new(&bytes).map(|mut reader| {
            while let Ok(Some(_)) = reader.next_section() {}
        });
    }

    #[test]
    fn save_round_trips(
        seed in any::<u64>(),
        tick in any::<u64>(),
        payload in proptest::collection::vec(any::<u8>(), 0..4096),
    ) {
        let save = SaveFile::new(seed, tick, payload);
        let bytes = save.to_bytes().unwrap();
        prop_assert_eq!(SaveFile::from_bytes(&bytes).unwrap(), save);
        // Any single-byte corruption is caught by the checksum.
        if !bytes.is_empty() {
            let mut corrupt = bytes.clone();
            let at = (seed as usize) % corrupt.len();
            corrupt[at] ^= 1;
            prop_assert!(SaveFile::from_bytes(&corrupt).is_err());
        }
    }

    #[test]
    fn replay_round_trips(
        seed in any::<u64>(),
        raw in proptest::collection::vec((any::<u64>(), proptest::collection::vec(any::<u8>(), 0..64)), 0..32),
        raw_sums in proptest::collection::vec((any::<u64>(), any::<u64>()), 0..32),
    ) {
        let mut recorder = ReplayRecorder::new(seed);
        for (tick, payload) in raw {
            recorder.record_command(tick, payload);
        }
        for (tick, hash) in raw_sums {
            recorder.record_checksum(tick, hash);
        }
        let replay = recorder.finish();
        let bytes = replay.to_bytes().unwrap();
        prop_assert_eq!(Replay::from_bytes(&bytes).unwrap(), replay);
    }

    #[test]
    fn sectioned_round_trips(
        seed in any::<u64>(),
        tick in any::<u64>(),
        sections in proptest::collection::vec((any::<u32>(), proptest::collection::vec(any::<u8>(), 0..256)), 0..16),
    ) {
        let mut save = SectionedSave::new(seed, tick);
        for (key, payload) in sections {
            save.insert(key, payload);
        }
        let bytes = save.to_bytes().unwrap();
        prop_assert_eq!(SectionedSave::from_bytes(&bytes).unwrap(), save);
    }
}
