use super::*;

use crate::persistence::PersistenceError;

fn sample() -> SectionedSave {
    let mut save = SectionedSave::new(0xDEAD_BEEF, 42);
    save.insert(10, vec![1, 2, 3]);
    save.insert(20, vec![4, 5]);
    save.insert(30, Vec::new());
    save
}

/// Appends the trailing checksum to a container body.
fn sign(bytes: &mut Vec<u8>) {
    let checksum = crate::persistence::crc32(bytes);
    bytes.extend_from_slice(&checksum.to_le_bytes());
}

/// Recomputes the trailing checksum after a test mutated a container.
fn resign(bytes: &mut Vec<u8>) {
    let body_len = bytes.len() - 4;
    bytes.truncate(body_len);
    sign(bytes);
}

/// Appends `extra` to the body and re-signs, producing a structurally valid
/// container with trailing bytes.
fn with_trailing(bytes: &[u8], extra: &[u8]) -> Vec<u8> {
    let mut out = bytes[..bytes.len() - 4].to_vec();
    out.extend_from_slice(extra);
    sign(&mut out);
    out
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
    assert_eq!(decoded.schema(), Schema::CURRENT);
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

    // `to_bytes` stays pinned to the current tag for a save built with `new`.
    let current_bytes = save.to_bytes().expect("encode");
    let current = SectionedReader::new(&current_bytes).expect("current schema header");
    assert_eq!(current.schema(), Schema::CURRENT);
}

#[test]
fn decoded_save_preserves_and_reencodes_its_own_schema() {
    let custom = Schema::new(7, 3);
    let mut save = SectionedSave::new_with_schema(1, 2, custom);
    save.insert(5, vec![9, 9]);
    let bytes = save.to_bytes().expect("encode");

    // The engine's default reader does not know the game's schema id.
    assert_eq!(
        SectionedSave::from_bytes(&bytes),
        Err(PersistenceError::UnsupportedSchema { id: 7, version: 3 })
    );
    assert!(SectionedReader::new(&bytes).is_err());

    let decoded = SectionedSave::from_bytes_with_schema(&bytes, custom).expect("game schema");
    assert_eq!(decoded.schema(), custom);
    assert_eq!(decoded, save);
    // Re-encoding writes the parsed tag back, not `Schema::CURRENT`.
    assert_eq!(decoded.to_bytes().expect("re-encode"), bytes);
}

#[test]
fn older_schema_version_is_read_and_preserved() {
    let save = sample();
    let written = Schema::new(Schema::CURRENT.id, Schema::CURRENT.version - 1);
    let expected = Schema::CURRENT;
    let bytes = save.to_bytes_with_schema(written).expect("encode");

    let decoded =
        SectionedSave::from_bytes_with_schema(&bytes, expected).expect("compatible schema");
    assert_eq!(decoded.schema(), written);
    assert_eq!(decoded.seed, save.seed);
    assert_eq!(decoded.tick, save.tick);
    assert_eq!(
        decoded.iter().collect::<Vec<_>>(),
        save.iter().collect::<Vec<_>>()
    );
    assert_eq!(decoded.to_bytes().expect("re-encode"), bytes);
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

    // So is a different schema tag.
    let mut c = SectionedSave::new_with_schema(
        a.seed,
        a.tick,
        Schema::new(Schema::CURRENT.id, Schema::CURRENT.version - 1),
    );
    for section in a.iter() {
        c.insert(section.key, section.payload.clone());
    }
    assert_ne!(a, c);
}

#[test]
fn duplicate_keys_are_rejected_on_decode() {
    let mut save = SectionedSave::new(1, 2);
    save.insert(7, vec![1]);
    let mut bytes = save.to_bytes().expect("encode");
    // Append a second section with the same key. The section count is the u32
    // after magic(4) + version(2) + seed(8) + tick(8) + schema(4 + 2).
    let count = u32::from_le_bytes(bytes[28..32].try_into().unwrap());
    bytes[28..32].copy_from_slice(&(count + 1).to_le_bytes());
    let body_len = bytes.len() - 4;
    bytes.truncate(body_len);
    bytes.extend_from_slice(&7u32.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.push(9);
    sign(&mut bytes);

    assert_eq!(
        SectionedSave::from_bytes(&bytes),
        Err(PersistenceError::DuplicateSection { key: 7 })
    );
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

mod corruption;
mod tolerant;
