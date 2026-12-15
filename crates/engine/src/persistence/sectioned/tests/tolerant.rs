//! Tolerant loading and reader state after structural errors.

use super::*;

#[test]
fn load_tolerant_reports_truncated_section() {
    // Header (32 bytes) + sections 10 and 20, then key 30 declaring three
    // payload bytes with only one present. The checksum is valid, so the
    // reader reaches the truncated section instead of failing on integrity.
    let save = sample();
    let mut body = save.to_bytes().expect("encode");
    body.truncate(body.len() - 4);
    let key_30_len = 57;
    let mut bytes = body[..key_30_len].to_vec();
    bytes.extend_from_slice(&3u32.to_le_bytes());
    bytes.push(0xFF);
    sign(&mut bytes);

    let mut target = SectionedSave::default();
    let mut reported = Vec::new();
    target
        .load_tolerant(&bytes, |key, error| reported.push((key, error)))
        .expect("tolerant load succeeds with the complete sections");

    assert_eq!(target.seed, 0xDEAD_BEEF);
    assert_eq!(target.tick, 42);
    assert_eq!(target.get(10), Some(&[1u8, 2, 3][..]));
    assert_eq!(target.get(20), Some(&[4u8, 5][..]));
    assert_eq!(target.get(30), None, "the truncated section is skipped");
    assert_eq!(reported, vec![(30, PersistenceError::Truncated)]);
}

#[test]
fn load_tolerant_keeps_existing_sections() {
    let mut target = SectionedSave::new(0, 0);
    target.insert(10, vec![0xAA]);
    target.insert(77, vec![0xBB]);

    let source = sample();
    target
        .load_tolerant(&source.to_bytes().expect("encode"), |_, _| {})
        .expect("valid save");

    assert_eq!(target.get(10), Some(&[1u8, 2, 3][..]), "same key replaced");
    assert_eq!(target.get(77), Some(&[0xBBu8][..]), "unrelated key kept");
    assert_eq!(target.seed, 0xDEAD_BEEF);
    assert_eq!(target.tick, 42);
}

#[test]
fn load_tolerant_leaves_the_target_untouched_on_error() {
    let source = sample();
    let bytes = with_trailing(&source.to_bytes().expect("encode"), &[0]);

    let mut target = SectionedSave::new(1, 1);
    target.insert(10, vec![0xAA]);
    let before = target.clone();

    assert_eq!(
        target.load_tolerant(&bytes, |_, _| {}),
        Err(PersistenceError::TrailingBytes)
    );
    assert_eq!(target, before, "a failed load commits nothing");
}

#[test]
fn load_tolerant_reports_duplicate_keys() {
    let mut save = SectionedSave::new(1, 2);
    save.insert(7, vec![1]);
    let mut bytes = save.to_bytes().expect("encode");
    let count = u32::from_le_bytes(bytes[28..32].try_into().unwrap());
    bytes[28..32].copy_from_slice(&(count + 1).to_le_bytes());
    let body_len = bytes.len() - 4;
    bytes.truncate(body_len);
    bytes.extend_from_slice(&7u32.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.push(9);
    sign(&mut bytes);

    let mut target = SectionedSave::default();
    let mut reported = Vec::new();
    target
        .load_tolerant(&bytes, |key, error| reported.push((key, error)))
        .expect("tolerantly loaded");
    assert_eq!(target.get(7), Some(&[9u8][..]), "the later section wins");
    assert_eq!(
        reported,
        vec![(7, PersistenceError::DuplicateSection { key: 7 })]
    );
}

#[test]
fn adversarial_counts_and_lengths_are_rejected() {
    // A section count far beyond the input is rejected before allocating.
    let save = sample();
    let mut bytes = save.to_bytes().expect("encode");
    bytes[28..32].copy_from_slice(&u32::MAX.to_le_bytes());
    resign(&mut bytes);
    assert_eq!(
        SectionedSave::from_bytes(&bytes),
        Err(PersistenceError::Truncated)
    );

    // A section length of u32::MAX cannot be satisfied by the input.
    let mut bytes = save.to_bytes().expect("encode");
    bytes[32..36].copy_from_slice(&10u32.to_le_bytes()); // key stays 10
    bytes[36..40].copy_from_slice(&u32::MAX.to_le_bytes());
    resign(&mut bytes);
    assert!(matches!(
        SectionedSave::from_bytes(&bytes),
        Err(PersistenceError::Truncated)
    ));
}

#[test]
fn reader_is_poisoned_after_a_structural_error() {
    let save = sample();
    let mut body = save.to_bytes().expect("encode");
    body.truncate(body.len() - 4);
    let mut bytes = body[..57].to_vec();
    bytes.extend_from_slice(&u32::MAX.to_le_bytes());
    sign(&mut bytes);

    let mut reader = SectionedReader::new(&bytes).expect("valid header");
    assert_eq!(
        reader.next_section().expect("first"),
        Some(Section::new(10, vec![1, 2, 3]))
    );
    assert_eq!(
        reader.next_section().expect("second"),
        Some(Section::new(20, vec![4, 5]))
    );
    let first_error = reader.next_section();
    assert!(first_error.is_err());
    // The next call repeats the error instead of reinterpreting the bytes.
    assert_eq!(reader.next_section(), first_error);
}
