use super::super::*;
use notmacro_engine::prelude::{PersistenceError, ReplayPlayer, ReplayRecorder, SaveFile};

#[test]
fn replay_based_save_is_rejected_without_mutating() {
    let game = Game::new(5);
    // The old format was seed, tick, command log and pending commands, with no
    // sectioned container header.
    let mut old_payload = Vec::new();
    old_payload.extend_from_slice(&game.sim().seed.to_le_bytes());
    old_payload.extend_from_slice(&game.sim().tick.to_le_bytes());
    old_payload.extend_from_slice(&0u32.to_le_bytes());
    old_payload.extend_from_slice(&0u32.to_le_bytes());
    let save = SaveFile::new(game.sim().seed, game.sim().tick, old_payload);

    let mut loaded = Game::new(1);
    let before = loaded.checksum();
    let error = save
        .restore_into(&mut loaded)
        .expect_err("old replay save must be rejected");
    assert!(matches!(error, PersistenceError::BadMagic { .. }));
    assert_eq!(
        loaded.checksum(),
        before,
        "a failed restore must not mutate"
    );
}

#[test]
fn replay_of_recorded_session_reproduces_final_checksum() {
    let seed = 0x5151;
    let script = [
        (
            1u64,
            PlayerCommand::Select {
                x0: 80,
                y0: 110,
                x1: 120,
                y1: 146,
            },
        ),
        (2, PlayerCommand::Move { x: 128, y: 128 }),
        (
            10,
            PlayerCommand::Queue {
                kind: UnitKind::Infantry,
            },
        ),
        (60, PlayerCommand::AttackMove { x: 64, y: 100 }),
        (
            120,
            PlayerCommand::Select {
                x0: 80,
                y0: 110,
                x1: 120,
                y1: 146,
            },
        ),
        (121, PlayerCommand::Move { x: 100, y: 100 }),
        (130, PlayerCommand::Stop),
    ];

    let mut recorder = ReplayRecorder::new(seed);
    let mut game = Game::new(seed);
    let mut next = 0;
    for tick in 1..=180u64 {
        while next < script.len() && script[next].0 == tick {
            let command = script[next].1;
            recorder.record_command(tick, command.to_bytes());
            game.push_command(command);
            next += 1;
        }
        game.tick();
    }
    let expected = game.checksum();
    recorder.record_checksum(180, expected);

    let mut player = ReplayPlayer::new(recorder.finish());
    let mut replayed = Game::new(seed);
    for _ in 1..=180u64 {
        let tick = replayed.sim().tick + 1;
        for bytes in player.commands_for_tick(tick) {
            replayed.push_command(PlayerCommand::from_bytes(&bytes).expect("valid command"));
        }
        replayed.tick();
    }
    assert_eq!(replayed.checksum(), expected);
    assert_eq!(player.verify_checksum(180, replayed.checksum()), Some(true));
}
