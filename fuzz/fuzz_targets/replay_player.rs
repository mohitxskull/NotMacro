#![no_main]

use libfuzzer_sys::fuzz_target;
use notmacro_engine::persistence::{Replay, ReplayPlayer};

// Decoding is covered by the `replay` target; this drives the *player* over a
// decoded replay: every command must be handed out exactly once, and checksum
// verification must never panic on hostile tick tables (duplicates, huge ticks).
fuzz_target!(|data: &[u8]| {
    let Ok(replay) = Replay::from_bytes(data) else {
        return;
    };
    let command_count = replay.commands().len();

    let mut player = ReplayPlayer::new(replay.clone());
    let mut handed_out = 0usize;
    // Recorded ticks are non-decreasing, so this walks every command once.
    for (tick, _) in replay.commands() {
        handed_out += player.commands_for_tick(*tick).len();
    }
    handed_out += player.commands_for_tick(u64::MAX).len();
    assert_eq!(
        handed_out, command_count,
        "every command is handed out exactly once"
    );
    assert!(player.is_finished());
    assert!(player.commands_for_tick(u64::MAX).is_empty());

    // Checksum verification is a pure lookup: exercise every recorded tick with
    // both the recorded and a mismatching hash.
    for (tick, hash) in replay.checksums() {
        let _ = player.verify_checksum(*tick, *hash);
        let _ = player.verify_checksum(*tick, hash.wrapping_add(1));
    }
    let _ = player.verify_checksum(u64::MAX, 0);
    let _ = player.verify_checksum(0, 0);
    let _ = player.seed();
});
