use super::replay::REPLAY_MAGIC;
use super::snapshot::SAVE_MAGIC;
use super::*;
use crate::test_support::mutate_bytes;

/// A toy game world used to exercise the [`Snapshot`] contract.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counter {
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

/// A toy world that also carries the seed and tick in its payload, like a
/// simulation does, so the save header can be cross-checked against it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Tracked {
    seed: u64,
    tick: u64,
    value: u64,
}

impl Snapshot for Tracked {
    fn snapshot(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.seed.to_le_bytes());
        out.extend_from_slice(&self.tick.to_le_bytes());
        out.extend_from_slice(&self.value.to_le_bytes());
    }

    fn restore(&mut self, bytes: &[u8]) -> Result<(), PersistenceError> {
        let mut reader = ByteReader::new(bytes);
        self.seed = reader.u64()?;
        self.tick = reader.u64()?;
        self.value = reader.u64()?;
        reader.finish()
    }

    fn header(&self) -> Option<(u64, u64)> {
        Some((self.seed, self.tick))
    }
}

pub(crate) fn sample_replay() -> Replay {
    let mut recorder = ReplayRecorder::new(0xDEAD_BEEF);
    recorder.record_command(0, vec![1u8, 2, 3]);
    recorder.record_command(2, vec![4u8]);
    recorder.record_command(2, vec![5u8, 6]);
    recorder.record_checksum(0, 0xAAAA);
    recorder.record_checksum(2, 0xBBBB);
    recorder.finish()
}

/// Appends the trailing checksum to a container body.
pub(crate) fn sign(bytes: &mut Vec<u8>) {
    let checksum = crc32(bytes);
    bytes.extend_from_slice(&checksum.to_le_bytes());
}

/// Recomputes the trailing checksum after a test mutated a container.
pub(crate) fn resign(bytes: &mut Vec<u8>) {
    let body_len = bytes.len() - 4;
    bytes.truncate(body_len);
    sign(bytes);
}

/// Appends `extra` to the body and re-signs, producing a structurally valid
/// container with trailing bytes.
pub(crate) fn with_trailing(bytes: &[u8], extra: &[u8]) -> Vec<u8> {
    let mut out = bytes[..bytes.len() - 4].to_vec();
    out.extend_from_slice(extra);
    sign(&mut out);
    out
}

#[test]
fn replay_round_trip() {
    let replay = sample_replay();
    let decoded = Replay::from_bytes(&replay.to_bytes().expect("encode")).expect("valid replay");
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
fn checksum_binary_search_checks_every_duplicate_tick() {
    let mut recorder = ReplayRecorder::new(0);
    recorder.record_checksum(5, 0xAAAA);
    recorder.record_checksum(1, 0x1111);
    recorder.record_checksum(5, 0xBBBB);
    recorder.record_checksum(9, 0x9999);
    let player = ReplayPlayer::new(recorder.finish());

    // Conflicting checksums for one tick mean neither value can be trusted.
    assert_eq!(player.verify_checksum(5, 0xAAAA), Some(false));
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
fn restore_into_rejects_a_header_that_disagrees_with_the_payload() {
    let state = Tracked {
        seed: 11,
        tick: 22,
        value: 33,
    };
    let save = SaveFile::from_snapshot(11, 22, &state);
    let mut restored = Tracked::default();
    save.restore_into(&mut restored).expect("matching header");
    assert_eq!(restored, state);

    let lying = SaveFile::new(99, 22, save.payload().to_vec());
    let mut restored = Tracked::default();
    assert_eq!(
        lying.restore_into(&mut restored),
        Err(PersistenceError::HeaderMismatch {
            expected_seed: 99,
            expected_tick: 22,
            found_seed: 11,
            found_tick: 22,
        })
    );
}

#[test]
fn rejects_bad_magic() {
    assert_ne!(SAVE_MAGIC, REPLAY_MAGIC);

    let mut save_bytes = SaveFile::new(1, 2, Vec::new()).to_bytes().expect("encode");
    save_bytes[0] = b'X';
    resign(&mut save_bytes);
    assert!(matches!(
        SaveFile::from_bytes(&save_bytes),
        Err(PersistenceError::BadMagic { .. })
    ));

    let mut replay_bytes = sample_replay().to_bytes().expect("encode");
    replay_bytes[0] = b'X';
    resign(&mut replay_bytes);
    assert!(matches!(
        Replay::from_bytes(&replay_bytes),
        Err(PersistenceError::BadMagic { .. })
    ));
}

#[test]
fn rejects_bad_version() {
    let mut bytes = SaveFile::new(1, 2, Vec::new()).to_bytes().expect("encode");
    bytes[4..6].copy_from_slice(&99u16.to_le_bytes());
    resign(&mut bytes);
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
    for len in 0..replay_bytes.len() {
        assert!(
            Replay::from_bytes(&replay_bytes[..len]).is_err(),
            "prefix of {len} bytes must be rejected"
        );
    }
}

#[test]
fn rejects_trailing_bytes() {
    let bytes = SaveFile::new(1, 2, vec![3]).to_bytes().expect("encode");
    assert_eq!(
        SaveFile::from_bytes(&with_trailing(&bytes, &[0])),
        Err(PersistenceError::TrailingBytes)
    );

    let bytes = sample_replay().to_bytes().expect("encode");
    assert_eq!(
        Replay::from_bytes(&with_trailing(&bytes, &[0])),
        Err(PersistenceError::TrailingBytes)
    );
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

mod properties;
mod structured;
