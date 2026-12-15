//! Structured adversarial cases: integrity, ordering, migration and IO.

use super::*;

#[test]
fn rejects_a_corrupt_checksum() {
    let mut bytes = SaveFile::new(1, 2, vec![3]).to_bytes().expect("encode");
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    assert!(matches!(
        SaveFile::from_bytes(&bytes),
        Err(PersistenceError::ChecksumMismatch { .. })
    ));

    let mut bytes = sample_replay().to_bytes().expect("encode");
    bytes[10] ^= 0x01;
    assert!(matches!(
        Replay::from_bytes(&bytes),
        Err(PersistenceError::ChecksumMismatch { .. })
    ));
}

#[test]
fn rejects_unsorted_replay_ticks() {
    // Hand-build a replay body with commands out of order: tick 9 then tick 1.
    let mut out = Vec::new();
    {
        let mut writer = ByteWriter::new(&mut out);
        writer.magic(REPLAY_MAGIC);
        writer.u16(REPLAY_FORMAT_VERSION);
        writer.u64(0);
        writer.u32(2);
        writer.u64(9);
        writer.bytes(&[1]).unwrap();
        writer.u64(1);
        writer.bytes(&[2]).unwrap();
        writer.u32(0);
    }
    sign(&mut out);

    assert_eq!(
        Replay::from_bytes(&out),
        Err(PersistenceError::OutOfOrder {
            previous: 9,
            found: 1,
        })
    );
}

#[test]
fn rejects_unsorted_replay_checksums() {
    let mut out = Vec::new();
    {
        let mut writer = ByteWriter::new(&mut out);
        writer.magic(REPLAY_MAGIC);
        writer.u16(REPLAY_FORMAT_VERSION);
        writer.u64(0);
        writer.u32(0);
        writer.u32(2);
        writer.u64(9);
        writer.u64(1);
        writer.u64(1);
        writer.u64(2);
    }
    sign(&mut out);

    assert!(matches!(
        Replay::from_bytes(&out),
        Err(PersistenceError::OutOfOrder { .. })
    ));
}

#[test]
fn migration_hook_reads_an_older_version() {
    let save = SaveFile::new(3, 4, vec![5, 6]);
    let mut bytes = save.to_bytes().expect("encode");
    bytes[4..6].copy_from_slice(&0u16.to_le_bytes());
    resign(&mut bytes);

    assert_eq!(
        SaveFile::from_bytes(&bytes),
        Err(PersistenceError::UnsupportedVersion(0))
    );
    let migrated = SaveFile::from_bytes_with(&bytes, |version, body| {
        assert_eq!(version, 0);
        Ok(body.to_vec())
    })
    .expect("migrated");
    assert_eq!(migrated, save);
}

#[test]
fn independent_format_versions() {
    // The three containers do not share a version constant.
    assert_eq!(SAVE_FORMAT_VERSION, 1);
    assert_eq!(REPLAY_FORMAT_VERSION, 1);
    assert_eq!(SECTIONED_VERSION, 1);
}

#[test]
fn write_atomic_replaces_the_destination() {
    let path = std::env::temp_dir().join(format!(
        "notmacro-atomic-{}-{}.bin",
        std::process::id(),
        crc32(b"atomic-write-test")
    ));
    write_atomic(&path, b"first").expect("write");
    assert_eq!(std::fs::read(&path).expect("read"), b"first");
    write_atomic(&path, b"second").expect("replace");
    assert_eq!(std::fs::read(&path).expect("read"), b"second");
    std::fs::remove_file(&path).expect("cleanup");
}
