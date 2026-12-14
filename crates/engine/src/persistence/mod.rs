//! Engine-generic persistence primitives: deterministic replays and save files.
//!
//! Nothing here knows about game concepts. A game records commands and state
//! hashes into a [`Replay`], or serialises its world through the [`Snapshot`]
//! trait into a [`SaveFile`]. Every format is a magic number, a version and
//! length-prefixed little-endian sections, so old or corrupt files are rejected
//! cleanly instead of being misread.

pub(crate) mod codec;
pub mod replay;
pub mod sectioned;
pub mod snapshot;

pub use codec::{ByteReader, ByteWriter};
pub use replay::{Replay, ReplayPlayer, ReplayRecorder};
pub use sectioned::{
    Schema, Section, SectionedReader, SectionedSave, SECTIONED_MAGIC, SECTIONED_VERSION,
};
pub use snapshot::{SaveFile, Snapshot};

/// Something that can go wrong while encoding or decoding persisted data.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PersistenceError {
    /// The container did not start with the expected magic number.
    #[error("bad magic: expected {expected:?}, found {found:?}")]
    BadMagic { expected: [u8; 4], found: [u8; 4] },
    /// The container was written by an incompatible format version.
    #[error("unsupported format version {0}")]
    UnsupportedVersion(u16),
    /// The container carried a schema tag this build cannot read.
    #[error("unsupported schema {id:#010x} version {version}")]
    UnsupportedSchema { id: u32, version: u16 },
    /// The input ended in the middle of a section.
    #[error("unexpected end of persistence input")]
    Truncated,
    /// The input carried a tag this build does not understand.
    #[error("invalid persistence tag {tag:#04x}")]
    InvalidTag { tag: u8 },
    /// A value did not fit the format's 32-bit length or count field.
    #[error("value too large to encode in the persistence format")]
    EncodeOverflow,
    /// Bytes were left over after the last section.
    #[error("trailing bytes after the end of the persistence container")]
    TrailingBytes,
}

#[cfg(test)]
mod tests {
    use super::replay::REPLAY_MAGIC;
    use super::snapshot::SAVE_MAGIC;
    use super::*;

    /// A toy game world used to exercise the [`Snapshot`] contract.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    struct Counter {
        value: u64,
    }

    impl Snapshot for Counter {
        fn snapshot(&self, out: &mut Vec<u8>) {
            out.extend_from_slice(&self.value.to_le_bytes());
        }

        fn restore(&mut self, bytes: &[u8]) -> Result<(), PersistenceError> {
            let value: [u8; 8] = bytes.try_into().map_err(|_| PersistenceError::Truncated)?;
            self.value = u64::from_le_bytes(value);
            Ok(())
        }
    }

    fn sample_replay() -> Replay {
        let mut recorder = ReplayRecorder::new(0xDEAD_BEEF);
        recorder.record_command(0, vec![1u8, 2, 3]);
        recorder.record_command(2, vec![4u8]);
        recorder.record_command(2, vec![5u8, 6]);
        recorder.record_checksum(0, 0xAAAA);
        recorder.record_checksum(2, 0xBBBB);
        recorder.finish()
    }

    #[test]
    fn replay_round_trip() {
        let replay = sample_replay();
        let decoded =
            Replay::from_bytes(&replay.to_bytes().expect("encode")).expect("valid replay");
        assert_eq!(decoded, replay);
        assert_eq!(decoded.seed(), 0xDEAD_BEEF);
        assert_eq!(decoded.commands().len(), 3);
        assert_eq!(decoded.checksums().len(), 2);
    }

    #[test]
    fn commands_stay_ordered_by_tick() {
        let mut recorder = ReplayRecorder::new(1);
        recorder.record_command(5, vec![5u8]);
        recorder.record_command(3, vec![3u8]);
        recorder.record_command(5, vec![6u8]);
        recorder.record_command(4, vec![4u8]);
        let replay = recorder.finish();

        let ticks: Vec<u64> = replay.commands().iter().map(|(tick, _)| *tick).collect();
        assert_eq!(ticks, vec![3, 4, 5, 5]);

        let tick_five: Vec<&[u8]> = replay
            .commands()
            .iter()
            .filter(|(tick, _)| *tick == 5)
            .map(|(_, payload)| payload.as_slice())
            .collect();
        assert_eq!(tick_five, vec![&[5u8][..], &[6u8][..]]);
    }

    #[test]
    fn player_consumes_commands_in_order() {
        let mut recorder = ReplayRecorder::new(9);
        recorder.record_command(0, vec![0u8]);
        recorder.record_command(1, vec![1u8]);
        recorder.record_command(1, vec![2u8]);
        let mut player = ReplayPlayer::new(recorder.finish());

        assert_eq!(player.seed(), 9);
        assert!(!player.is_finished());
        assert_eq!(player.commands_for_tick(0), vec![vec![0u8]]);
        assert_eq!(player.commands_for_tick(1), vec![vec![1u8], vec![2u8]]);
        assert!(player.is_finished());
        assert!(player.commands_for_tick(1).is_empty());
    }

    #[test]
    fn checksum_verification_hit_and_miss() {
        let player = ReplayPlayer::new(sample_replay());
        assert_eq!(player.verify_checksum(0, 0xAAAA), Some(true));
        assert_eq!(player.verify_checksum(2, 0xFFFF), Some(false));
        assert_eq!(player.verify_checksum(1, 0xAAAA), None);
    }

    #[test]
    fn out_of_order_recording_is_sorted_once_at_finish() {
        let mut recorder = ReplayRecorder::new(3);
        recorder.record_command(4, vec![4u8]);
        recorder.record_command(2, vec![2u8]);
        recorder.record_command(4, vec![5u8]);
        recorder.record_command(0, vec![0u8]);
        recorder.record_checksum(9, 0x99);
        recorder.record_checksum(1, 0x11);
        recorder.record_checksum(9, 0xAA);
        let replay = recorder.finish();

        let ticks: Vec<u64> = replay.commands().iter().map(|(tick, _)| *tick).collect();
        assert_eq!(ticks, vec![0, 2, 4, 4]);
        // Stable sort: same-tick commands keep submission order.
        assert_eq!(replay.commands()[2].1, vec![4u8]);
        assert_eq!(replay.commands()[3].1, vec![5u8]);
        assert_eq!(replay.checksums(), &[(1, 0x11), (9, 0x99), (9, 0xAA)]);

        // The encoded form preserves the sorted order exactly.
        assert_eq!(
            Replay::from_bytes(&replay.to_bytes().expect("encode")).unwrap(),
            replay
        );
    }

    #[test]
    fn checksum_binary_search_handles_duplicate_ticks() {
        let mut recorder = ReplayRecorder::new(0);
        recorder.record_checksum(5, 0xAAAA);
        recorder.record_checksum(1, 0x1111);
        recorder.record_checksum(5, 0xBBBB);
        recorder.record_checksum(9, 0x9999);
        let player = ReplayPlayer::new(recorder.finish());

        // Duplicate ticks resolve to the first recorded entry, deterministically.
        assert_eq!(player.verify_checksum(5, 0xAAAA), Some(true));
        assert_eq!(player.verify_checksum(5, 0xBBBB), Some(false));
        assert_eq!(player.verify_checksum(1, 0x1111), Some(true));
        assert_eq!(player.verify_checksum(1, 0xFFFF), Some(false));
        assert_eq!(player.verify_checksum(9, 0x9999), Some(true));
        assert_eq!(player.verify_checksum(0, 0), None);
        assert_eq!(player.verify_checksum(10, 0), None);
    }

    #[test]
    fn save_round_trip() {
        let save = SaveFile::new(42, 7, vec![9u8, 8, 7]);
        let decoded = SaveFile::from_bytes(&save.to_bytes().expect("encode")).expect("valid save");
        assert_eq!(decoded, save);
    }

    #[test]
    fn snapshot_round_trip() {
        let state = Counter { value: 0x0102_0304 };
        let save = SaveFile::from_snapshot(5, 6, &state);
        let mut restored = Counter::default();
        save.restore_into(&mut restored).expect("valid snapshot");
        assert_eq!(restored, state);
    }

    #[test]
    fn rejects_bad_magic() {
        assert_ne!(SAVE_MAGIC, REPLAY_MAGIC);

        let mut save_bytes = SaveFile::new(1, 2, Vec::new()).to_bytes().expect("encode");
        save_bytes[0] = b'X';
        assert!(matches!(
            SaveFile::from_bytes(&save_bytes),
            Err(PersistenceError::BadMagic { .. })
        ));

        let mut replay_bytes = sample_replay().to_bytes().expect("encode");
        replay_bytes[0] = b'X';
        assert!(matches!(
            Replay::from_bytes(&replay_bytes),
            Err(PersistenceError::BadMagic { .. })
        ));
    }

    #[test]
    fn rejects_bad_version() {
        let mut bytes = SaveFile::new(1, 2, Vec::new()).to_bytes().expect("encode");
        bytes[4..6].copy_from_slice(&99u16.to_le_bytes());
        assert_eq!(
            SaveFile::from_bytes(&bytes),
            Err(PersistenceError::UnsupportedVersion(99))
        );
    }

    #[test]
    fn rejects_truncated_bytes() {
        let bytes = SaveFile::new(1, 2, vec![1, 2, 3])
            .to_bytes()
            .expect("encode");
        for len in 0..bytes.len() {
            assert!(
                SaveFile::from_bytes(&bytes[..len]).is_err(),
                "prefix of {len} bytes must be rejected"
            );
        }

        let replay_bytes = sample_replay().to_bytes().expect("encode");
        assert!(Replay::from_bytes(&replay_bytes[..replay_bytes.len() - 1]).is_err());
    }

    #[test]
    fn rejects_trailing_bytes() {
        let mut bytes = SaveFile::new(1, 2, vec![3]).to_bytes().expect("encode");
        bytes.push(0);
        assert_eq!(
            SaveFile::from_bytes(&bytes),
            Err(PersistenceError::TrailingBytes)
        );
    }

    fn xorshift64(state: &mut u64) -> u64 {
        let mut value = *state;
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        *state = value;
        value
    }

    fn mutate_bytes(base: &[u8], rng: &mut u64) -> Vec<u8> {
        let mut bytes = base.to_vec();
        for _ in 0..1 + xorshift64(rng) % 4 {
            match xorshift64(rng) % 5 {
                0 if !bytes.is_empty() => {
                    let at = xorshift64(rng) as usize % bytes.len();
                    bytes[at] = xorshift64(rng) as u8;
                }
                1 if !bytes.is_empty() => {
                    let at = xorshift64(rng) as usize % bytes.len();
                    bytes[at] ^= 1 << (xorshift64(rng) % 8);
                }
                2 => {
                    let at = xorshift64(rng) as usize % (bytes.len() + 1);
                    bytes.insert(at, xorshift64(rng) as u8);
                }
                3 if !bytes.is_empty() => {
                    let at = xorshift64(rng) as usize % bytes.len();
                    bytes.remove(at);
                }
                _ => {
                    for _ in 0..xorshift64(rng) % 8 {
                        bytes.push(xorshift64(rng) as u8);
                    }
                }
            }
        }
        bytes
    }

    #[test]
    fn mutated_replay_and_save_bytes_never_panic_and_decoded_values_reencode() {
        let replay = sample_replay().to_bytes().expect("encode");
        let save = SaveFile::new(0x1234, 9, vec![1, 2, 3, 4, 5])
            .to_bytes()
            .expect("encode");
        let mut rng = 0x1357_9BDF_2468_ACE0;
        for _ in 0..1000 {
            let bytes = mutate_bytes(&replay, &mut rng);
            if let Ok(value) = Replay::from_bytes(&bytes) {
                assert_eq!(
                    Replay::from_bytes(&value.to_bytes().expect("encode")),
                    Ok(value)
                );
            }
            let bytes = mutate_bytes(&save, &mut rng);
            if let Ok(value) = SaveFile::from_bytes(&bytes) {
                assert_eq!(
                    SaveFile::from_bytes(&value.to_bytes().expect("encode")),
                    Ok(value)
                );
            }
        }
    }
}
