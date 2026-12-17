//! Pending-command decoding tests for the sectioned snapshot.

use notmacro_engine::prelude::ByteWriter;

use super::*;

fn pending_bytes(entries: &[(u64, u64, PlayerCommand)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut writer = ByteWriter::new(&mut out);
    for (tick, sequence, command) in entries {
        writer.u64(*tick);
        writer.u64(*sequence);
        writer.bytes(&command.to_bytes()).expect("command fits");
    }
    out
}

#[test]
fn duplicate_pending_command_keys_are_rejected() {
    let bytes = pending_bytes(&[(5, 7, PlayerCommand::Stop), (5, 7, PlayerCommand::Stop)]);
    let mut reader = ByteReader::new(&bytes);
    assert!(matches!(
        decode_pending(&mut reader, 2, 8),
        Err(PersistenceError::InvalidState { .. })
    ));
}

#[test]
fn a_next_sequence_behind_a_pending_entry_is_rejected() {
    let bytes = pending_bytes(&[(5, 7, PlayerCommand::Stop)]);

    let mut reader = ByteReader::new(&bytes);
    assert!(matches!(
        decode_pending(&mut reader, 1, 7),
        Err(PersistenceError::InvalidState { .. })
    ));

    let mut reader = ByteReader::new(&bytes);
    assert_eq!(
        decode_pending(&mut reader, 1, 8).expect("sequence is ahead"),
        vec![(5, 7, PlayerCommand::Stop)]
    );
}
