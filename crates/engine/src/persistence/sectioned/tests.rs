use super::*;

use crate::persistence::PersistenceError;

fn sample() -> SectionedSave {
    let mut save = SectionedSave::new(0xDEAD_BEEF, 42);
    save.insert(10, vec![1, 2, 3]);
    save.insert(20, vec![4, 5]);
    save.insert(30, Vec::new());
    save
}

#[test]
fn round_trip() {
    let save = sample();
    let bytes = save.to_bytes().expect("encode");
    assert_eq!(&bytes[..4], &SECTIONED_MAGIC);
    let decoded = SectionedSave::from_bytes(&bytes).expect("valid sectioned save");
    assert_eq!(decoded, save);
    assert_eq!(decoded.seed, 0xDEAD_BEEF);
    assert_eq!(decoded.tick, 42);
    assert_eq!(decoded.len(), 3);
}

#[test]
fn explicit_schema_round_trips_through_the_reader() {
    let save = sample();
    // An older version of the current schema: still compatible, but not the
    // tag `to_bytes` stamps.
    let schema = Schema::new(
        Schema::CURRENT.id,
        Schema::CURRENT.version.saturating_sub(1),
    );
    assert_ne!(schema, Schema::CURRENT);

    let bytes = save.to_bytes_with_schema(schema).expect("encode");
    let mut reader = SectionedReader::new(&bytes).expect("compatible schema header");
    assert_eq!(reader.schema(), schema);
    assert_eq!(reader.seed(), save.seed);
    assert_eq!(reader.tick(), save.tick);
    assert_eq!(reader.remaining_sections(), 3);

    let mut decoded = SectionedSave::new(reader.seed(), reader.tick());
    while let Some(section) = reader.next_section().expect("valid section") {
        decoded.insert(section.key, section.payload);
    }
    assert!(reader.is_empty());
    assert_eq!(decoded, save);

    // `to_bytes` stays pinned to the current tag.
    let current_bytes = save.to_bytes().expect("encode");
    let current = SectionedReader::new(&current_bytes).expect("current schema header");
    assert_eq!(current.schema(), Schema::CURRENT);
}

#[test]
fn empty_save_round_trip() {
    let save = SectionedSave::new(7, 9);
    let decoded =
        SectionedSave::from_bytes(&save.to_bytes().expect("encode")).expect("valid empty save");
    assert_eq!(decoded, save);
    assert!(decoded.is_empty());
}

#[test]
fn insert_replaces_and_remove() {
    let mut save = SectionedSave::new(1, 2);
    save.insert(5, vec![1]);
    save.insert(6, vec![2]);
    save.insert(5, vec![3, 3]);

    assert_eq!(save.len(), 2);
    assert_eq!(save.get(5), Some(&[3u8, 3][..]));
    assert_eq!(
        save.iter().next().map(|section| section.key),
        Some(5),
        "replace keeps the position"
    );

    assert_eq!(save.remove(5), Some(vec![3, 3]));
    assert_eq!(save.get(5), None);
    assert_eq!(save.remove(5), None);
    assert_eq!(save.len(), 1);
}

#[test]
fn section_index_survives_replace_and_remove() {
    let mut save = SectionedSave::new(3, 4);
    for key in [50u32, 10, 30, 20, 40] {
        save.insert(key, vec![key as u8]);
    }
    // Replace in place: same key, same position, new payload.
    save.insert(30, vec![0xEE, 0xEE]);
    assert_eq!(save.get(30), Some(&[0xEEu8, 0xEE][..]));
    assert_eq!(
        save.iter().nth(2).map(|section| section.key),
        Some(30),
        "replace keeps insertion position"
    );

    // Removing a middle section shifts later positions; the index must follow.
    assert_eq!(save.remove(30), Some(vec![0xEE, 0xEE]));
    assert_eq!(save.get(30), None);
    for key in [50u32, 10, 20, 40] {
        assert_eq!(save.get(key), Some(&[key as u8][..]), "key {key}");
    }
    assert_eq!(
        save.iter().map(|s| s.key).collect::<Vec<_>>(),
        vec![50, 10, 20, 40],
        "removal preserves the relative order"
    );
    assert_eq!(save.len(), 4);

    // The index is rebuilt on decode and agrees with the encoded sections.
    let decoded = SectionedSave::from_bytes(&save.to_bytes().expect("encode")).expect("valid save");
    assert_eq!(decoded, save);
    for key in [50u32, 10, 20, 40] {
        assert_eq!(decoded.get(key), save.get(key));
    }
}

#[test]
fn equality_tracks_contents_not_the_cached_index() {
    // Two saves built through different insert/remove histories but with the
    // same observable contents compare equal.
    let mut a = sample();
    a.remove(20);
    a.insert(20, vec![4, 5]);

    let mut b = SectionedSave::new(0xDEAD_BEEF, 42);
    b.insert(10, vec![1, 2, 3]);
    b.insert(30, Vec::new());
    b.insert(20, vec![4, 5]);

    assert_eq!(a, b);

    // Decoding rebuilds the index from scratch; equality is unaffected.
    let decoded = SectionedSave::from_bytes(&a.to_bytes().expect("encode")).expect("valid save");
    assert_eq!(decoded, a);

    // A different payload is still observable.
    b.insert(20, vec![9]);
    assert_ne!(a, b);
}

#[test]
fn duplicate_keys_decode_last_one_wins() {
    let mut save = SectionedSave::new(1, 2);
    save.insert(7, vec![1]);
    let mut bytes = save.to_bytes().expect("encode");
    // Append a second section with the same key. The section count is the u32
    // after magic(4) + version(2) + seed(8) + tick(8) + schema(4 + 2).
    let count = u32::from_le_bytes(bytes[28..32].try_into().unwrap());
    bytes[28..32].copy_from_slice(&(count + 1).to_le_bytes());
    bytes.extend_from_slice(&7u32.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.push(9);

    let decoded = SectionedSave::from_bytes(&bytes).expect("valid save");
    assert_eq!(decoded.len(), 1, "duplicate key collapses to one section");
    assert_eq!(decoded.get(7), Some(&[9u8][..]));
}

#[test]
fn unknown_keys_are_kept_and_can_be_ignored() {
    let mut save = sample();
    save.insert(999, vec![9, 9]);

    let decoded = SectionedSave::from_bytes(&save.to_bytes().expect("encode")).expect("valid save");
    assert_eq!(decoded.get(999), Some(&[9u8, 9][..]));

    let mut handled = Vec::new();
    let errors = decoded.restore_known(|key, payload| {
        if key == 999 {
            // An older build does not know this subsystem: ignore it.
            return Ok(());
        }
        handled.push((key, payload.to_vec()));
        Ok(())
    });
    assert!(errors.is_empty());
    assert_eq!(
        handled,
        vec![(10, vec![1, 2, 3]), (20, vec![4, 5]), (30, vec![])]
    );
}

#[test]
fn corrupt_section_is_skipped_by_restore_known() {
    let save = sample();
    let decoded = SectionedSave::from_bytes(&save.to_bytes().expect("encode")).expect("valid save");

    let mut restored = Vec::new();
    let errors = decoded.restore_known(|key, payload| {
        if key == 20 {
            return Err(PersistenceError::Truncated);
        }
        restored.push((key, payload.to_vec()));
        Ok(())
    });

    assert_eq!(restored, vec![(10, vec![1, 2, 3]), (30, vec![])]);
    assert_eq!(errors, vec![(20, PersistenceError::Truncated)]);
}

#[test]
fn load_tolerant_reports_truncated_section() {
    let save = sample();
    let mut bytes = save.to_bytes().expect("encode");
    // Cut into the last section's (empty) payload: its length prefix says
    // the section ends past the input.
    let last_len_at = bytes.len() - 4;
    bytes[last_len_at..].copy_from_slice(&3u32.to_le_bytes());
    bytes.extend_from_slice(&[0xFF]);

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
fn schema_compatibility() {
    let current = Schema::new(7, 3);
    assert!(Schema::new(7, 3).is_compatible(current));
    assert!(
        Schema::new(7, 2).is_compatible(current),
        "older data is readable"
    );
    assert!(
        !Schema::new(7, 4).is_compatible(current),
        "newer data is rejected"
    );
    assert!(!Schema::new(8, 3).is_compatible(current), "ids must match");

    assert!(Schema::new(7, 3).is_exact(current));
    assert!(!Schema::new(7, 2).is_exact(current));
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
