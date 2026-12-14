use super::super::*;
use notmacro_engine::persistence::ReplayRecorder;

#[test]
fn same_seed_produces_identical_checksum() {
    let a = run_headless_demo(0x1234_5678, 180);
    let b = run_headless_demo(0x1234_5678, 180);
    assert_eq!(a, b, "determinism violated: {a} != {b}");
}

#[test]
fn same_seed_with_economy_and_ai_is_deterministic() {
    let a = run_headless_demo(0xDEAD_BEEF, 360);
    let b = run_headless_demo(0xDEAD_BEEF, 360);
    assert_eq!(a, b, "determinism violated with new systems: {a} != {b}");
}

#[test]
fn different_seeds_produce_different_checksums() {
    let a = run_headless_demo(1, 60);
    let b = run_headless_demo(2, 60);
    assert_ne!(a, b);
}

#[test]
fn manual_tick_and_advance_drive_the_same_clock() {
    // `tick()` steps manually while `advance()` consumes the accumulator; both
    // must increment through the same Simulation path and leave identical state.
    let mut manual = Game::new(0xC10C);
    let mut driven = Game::new(0xC10C);
    for _ in 0..5 {
        manual.tick();
        assert_eq!(
            driven.advance(notmacro_engine::sim::FixedClock::DT),
            1,
            "one frame delta must run exactly one tick"
        );
    }
    assert_eq!(manual.sim().tick, driven.sim().tick);
    assert_eq!(manual.checksum(), driven.checksum());
}

#[test]
fn selection_and_move_orders_are_deterministic() {
    let mut game = Game::new(99);
    assert_eq!(game.unit_count(), 300);
    let selected = game.select_in_rect(80, 110, 120, 146);
    assert!(selected > 0);
    assert_eq!(game.issue_move(128, 128), selected);
    let expected = game.checksum();
    let mut other = Game::new(99);
    other.select_in_rect(80, 110, 120, 146);
    other.issue_move(128, 128);
    assert_eq!(other.checksum(), expected);
}

#[test]
fn advance_with_after_tick_records_one_checksum_per_tick_in_order() {
    let mut game = Game::new(0x9999);
    let mut recorder = ReplayRecorder::new(game.sim().seed);
    let start = game.sim().tick;

    // 0.1 s is exactly six fixed ticks (integer accumulator, no epsilon).
    let ran = game.advance_with_after_tick(
        0.1,
        |_| Vec::new(),
        |game| recorder.record_checksum(game.sim().tick, game.checksum()),
    );

    assert_eq!(ran, 6);
    let replay = recorder.finish();
    let checksums = replay.checksums();
    assert_eq!(checksums.len(), 6, "one checksum per simulation tick");
    for (offset, (tick, _)) in checksums.iter().enumerate() {
        assert_eq!(
            *tick,
            start + 1 + offset as u64,
            "checksums must be recorded in tick order"
        );
    }
}
