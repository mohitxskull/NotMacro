//! Corruption and fuzz tests for sectioned saves.

use super::*;
use crate::persistence::PersistenceError;
use crate::test_support::mutate_bytes;

#[test]
fn rejects_bad_magic() {
    let mut bytes = sample().to_bytes().expect("encode");
    bytes[0] = b'X';
    assert!(matches!(
        SectionedSave::from_bytes(&bytes),
        Err(PersistenceError::BadMagic { .. })
    ));
}

#[test]
fn rejects_bad_version() {
    let mut bytes = sample().to_bytes().expect("encode");
    bytes[4..6].copy_from_slice(&99u16.to_le_bytes());
    assert_eq!(
        SectionedSave::from_bytes(&bytes),
        Err(PersistenceError::UnsupportedVersion(99))
    );
}

#[test]
fn rejects_bad_schema() {
    let mut bytes = sample().to_bytes().expect("encode");
    // magic(4) + version(2) + seed(8) + tick(8) = 22 -> schema id, then version.
    bytes[26..28].copy_from_slice(&99u16.to_le_bytes());
    assert_eq!(
        SectionedSave::from_bytes(&bytes),
        Err(PersistenceError::UnsupportedSchema { id: 1, version: 99 })
    );

    let mut bytes = sample().to_bytes().expect("encode");
    bytes[22..26].copy_from_slice(&1234u32.to_le_bytes());
    assert_eq!(
        SectionedSave::from_bytes(&bytes),
        Err(PersistenceError::UnsupportedSchema {
            id: 1234,
            version: 1
        })
    );
}

#[test]
fn rejects_truncated_bytes() {
    let bytes = sample().to_bytes().expect("encode");
    for len in 0..bytes.len() {
        assert!(
            SectionedSave::from_bytes(&bytes[..len]).is_err(),
            "prefix of {len} bytes must be rejected"
        );
    }
}

#[test]
fn rejects_trailing_bytes() {
    let mut bytes = sample().to_bytes().expect("encode");
    bytes.push(0);
    assert_eq!(
        SectionedSave::from_bytes(&bytes),
        Err(PersistenceError::TrailingBytes)
    );
}

#[test]
fn mutated_sectioned_bytes_never_panic_and_decoded_values_reencode() {
    let base = sample().to_bytes().expect("encode");
    let mut rng = 0x2468_ACE0_1357_9BDF;
    for _ in 0..1000 {
        let bytes = mutate_bytes(&base, &mut rng);
        if let Ok(value) = SectionedSave::from_bytes(&bytes) {
            assert_eq!(
                SectionedSave::from_bytes(&value.to_bytes().expect("encode")),
                Ok(value)
            );
        }
    }
}
