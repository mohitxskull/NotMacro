//! Save/load/replay-export hotkeys and their file I/O.

use notmacro_engine::prelude::{write_atomic, Camera2D, KeyCode, Replay, ReplayRecorder, SaveFile};
use notmacro_game::world::Game;

use super::input::{self, FrameInput};
use super::screen::Screen;
use super::state::{
    reproducible_checksum, AppState, StatusNote, CAMERA_START, REPLAY_PATH, SAVE_PATH,
};

/// Handles the `F5` / `F9` / `F6` persistence hotkeys outside the title screen.
///
/// Saving and loading are session actions: during playback the live world is
/// the replayed one, so `F5`/`F9` are refused there (they would overwrite the
/// player's save with a replay state or abandon the replay). Exporting the
/// replay (`F6`) is meaningful in every screen.
pub(super) fn handle_hotkeys(state: &mut AppState, input: &FrameInput) {
    if state.screen == Screen::Menu {
        return;
    }
    if state.screen != Screen::Replay {
        if input::just_pressed(input, &state.prev_keys, KeyCode::F5) {
            save_game(state);
        }
        if input::just_pressed(input, &state.prev_keys, KeyCode::F9) {
            load_game(state);
        }
    }
    if input::just_pressed(input, &state.prev_keys, KeyCode::F6) {
        export_replay(state);
    }
}

/// Writes a save file for the current game (`F5`).
fn save_game(state: &mut AppState) {
    let save = SaveFile::from_snapshot(state.game.sim().seed, state.game.sim().tick, &state.game);
    let bytes = match save.to_bytes() {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("could not encode {SAVE_PATH}: {error}");
            state.status_note = Some(StatusNote::failure(format!("SAVE FAILED {SAVE_PATH}")));
            return;
        }
    };
    match write_validated_save(SAVE_PATH, &bytes) {
        Ok(()) => state.status_note = Some(StatusNote::success(format!("SAVED {SAVE_PATH}"))),
        Err(error) => {
            eprintln!("{error}");
            state.status_note = Some(StatusNote::failure(format!("SAVE FAILED {SAVE_PATH}")));
        }
    }
}

/// Validates the encoded save, then replaces `path` atomically.
///
/// Nothing is written until the container decodes and its payload restores
/// into a scratch world, so a corrupt save can never clobber a good file. The
/// rename itself is handled by [`write_atomic`], which keeps the old file if
/// writing or replacing fails.
fn write_validated_save(path: &str, bytes: &[u8]) -> Result<(), String> {
    let save = SaveFile::from_bytes(bytes)
        .map_err(|error| format!("could not decode {path} before writing: {error}"))?;
    let restored = Game::from_snapshot(save.seed(), save.payload())
        .map_err(|error| format!("could not restore {path} before writing: {error}"))?;
    if restored.sim().seed != save.seed() || restored.sim().tick != save.tick() {
        return Err(format!(
            "{path} header does not match the restored world (seed/tick)"
        ));
    }
    write_atomic(path, bytes).map_err(|error| format!("could not write {path}: {error}"))
}

/// Loads a save file, rebuilding the game and the app state (`F9`).
fn load_game(state: &mut AppState) {
    let bytes = match std::fs::read(SAVE_PATH) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("could not read {SAVE_PATH}: {error}");
            state.status_note = Some(StatusNote::failure(format!("LOAD FAILED {SAVE_PATH}")));
            return;
        }
    };
    let (game, recorder) = match restore_session(&bytes) {
        Ok(restored) => restored,
        Err(error) => {
            eprintln!("could not load {SAVE_PATH}: {error}");
            state.status_note = Some(StatusNote::failure(format!("LOAD FAILED {SAVE_PATH}")));
            return;
        }
    };

    state.game = game;
    state.recorder = Some(recorder);
    state.replay = None;
    state.playback = None;
    state.replay_return = None;
    state.screen = Screen::Playing;
    state.camera = Camera2D::new(CAMERA_START, 1.0);
    state.camera_target = CAMERA_START;
    state.drag_start = None;
    state.prev_left = false;
    state.destination.clear();
    state.particles.clear();
    state.build_mode = None;
    state.queue_note = None;
    state.status_note = Some(StatusNote::success(format!("LOADED {SAVE_PATH}")));
}

/// Decodes a save and rebuilds the playable session around it.
///
/// The returned recorder covers the whole session: the applied command log at
/// its original ticks, then commands still pending at the save tick. A
/// checksum is only recorded for the load tick when the inbox is empty (the
/// same policy as live recording), because playback injects pending commands
/// later and could never reproduce a hash that includes them.
fn restore_session(bytes: &[u8]) -> Result<(Game, ReplayRecorder), String> {
    let save = SaveFile::from_bytes(bytes).map_err(|error| format!("decode: {error}"))?;
    let game = Game::from_snapshot(save.seed(), save.payload())
        .map_err(|error| format!("restore: {error}"))?;

    // Seed a fresh recording with the restored command history so a replay
    // exported after loading still covers the whole session.
    let mut recorder = ReplayRecorder::new(game.sim().seed);
    for (tick, command) in game.command_log() {
        recorder.record_command(*tick, command.to_bytes());
    }
    let tick = game.sim().tick;
    // Pending commands run at their scheduled tick, or on the next tick for
    // ones scheduled at the current tick.
    for (scheduled, command) in game.scheduled_commands() {
        recorder.record_command(scheduled.max(tick + 1), command.to_bytes());
    }
    if let Some(checksum) = reproducible_checksum(&game) {
        recorder.record_checksum(tick, checksum);
    }
    Ok((game, recorder))
}

/// Exports the current or last finished replay (`F6`).
fn export_replay(state: &mut AppState) {
    let replay = match &state.recorder {
        Some(recorder) => Some(recorder.clone().finish()),
        None => state.replay.clone(),
    };
    let Some(replay) = replay else {
        return;
    };
    let bytes = match replay.to_bytes() {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("could not encode {REPLAY_PATH}: {error}");
            state.status_note = Some(StatusNote::failure(format!(
                "REPLAY EXPORT FAILED {REPLAY_PATH}"
            )));
            return;
        }
    };
    let result = Replay::from_bytes(&bytes)
        .map_err(|error| format!("could not decode {REPLAY_PATH}: {error}"))
        .and_then(|_| {
            write_atomic(REPLAY_PATH, &bytes)
                .map_err(|error| format!("could not write {REPLAY_PATH}: {error}"))
        });
    match result {
        Ok(()) => state.status_note = Some(StatusNote::success(format!("EXPORTED {REPLAY_PATH}"))),
        Err(error) => {
            eprintln!("{error}");
            state.status_note = Some(StatusNote::failure(format!(
                "REPLAY EXPORT FAILED {REPLAY_PATH}"
            )));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use notmacro_engine::prelude::{FixedClock, ReplayPlayer};
    use notmacro_game::world::PlayerCommand;

    use super::*;

    fn temp_path(name: &str) -> std::path::PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "notmacro-{name}-{}-{unique}.sav",
            std::process::id()
        ))
    }

    #[test]
    fn a_failed_validation_leaves_the_previous_save_intact() {
        let path = temp_path("atomic");
        let mut game = Game::new(7);
        for _ in 0..3 {
            game.tick();
        }
        let good = SaveFile::from_snapshot(game.sim().seed, game.sim().tick, &game)
            .to_bytes()
            .expect("encode a valid save");
        write_validated_save(path.to_str().expect("utf-8 temp path"), &good).expect("valid save");
        let before = std::fs::read(&path).expect("the previous save exists");

        assert!(
            write_validated_save(path.to_str().expect("utf-8 temp path"), b"not a save").is_err(),
            "a corrupt container must be rejected"
        );
        assert_eq!(
            std::fs::read(&path).expect("the save is still there"),
            before,
            "validation happens before the atomic replace"
        );
        std::fs::remove_file(&path).expect("cleanup");
    }

    /// Re-simulates `replay`, returning mismatching recorded ticks and the
    /// checksum playback reaches at `at_tick`.
    fn replay_check(replay: &Replay, at_tick: u64) -> (Vec<u64>, Option<u64>) {
        let last = replay
            .checksums()
            .last()
            .map(|(tick, _)| *tick)
            .unwrap_or(0)
            .max(at_tick);
        let mut game = Game::new(replay.seed());
        let mut player = ReplayPlayer::new(replay.clone());
        let mut mismatches = Vec::new();
        let mut at_checksum = (game.sim().tick == at_tick).then(|| game.checksum());
        while game.sim().tick < last {
            let before = game.sim().tick;
            game.advance_with_after_tick(
                FixedClock::DT,
                |tick| {
                    player
                        .commands_for_tick(tick)
                        .into_iter()
                        .filter_map(|bytes| PlayerCommand::from_bytes(&bytes).ok())
                        .collect()
                },
                |_| {},
            );
            let after = game.sim().tick;
            if after == before {
                break;
            }
            if player.verify_checksum(after, game.checksum()) == Some(false) {
                mismatches.push(after);
            }
            if after == at_tick {
                at_checksum = Some(game.checksum());
            }
        }
        (mismatches, at_checksum)
    }

    #[test]
    fn a_loaded_pending_order_is_not_checksummed_and_replays_cleanly() {
        let seed = 0xC0FFEE;
        let mut game = Game::new(seed);
        for _ in 0..10 {
            game.tick();
        }
        // A delayed Stop is still waiting in the inbox at the save tick.
        game.set_command_delay(3);
        game.push_local_command(PlayerCommand::Stop);
        let tick = game.sim().tick;
        assert!(
            game.pending_commands().next().is_some(),
            "the Stop is still pending"
        );
        let bytes = SaveFile::from_snapshot(seed, tick, &game)
            .to_bytes()
            .expect("encode");

        let (restored, recorder) = restore_session(&bytes).expect("restore");
        assert_eq!(restored.sim().tick, tick);
        let replay = recorder.finish();
        assert!(
            !replay
                .checksums()
                .iter()
                .any(|(recorded, _)| *recorded == tick),
            "a tick with a pending command must not record a checksum"
        );

        let naive = restored.checksum();
        let (mismatches, replayed) = replay_check(&replay, tick);
        assert!(
            mismatches.is_empty(),
            "the exported replay verifies, mismatches: {mismatches:?}"
        );
        assert_eq!(
            replayed.map(|_| ()),
            Some(()),
            "playback reached the save tick"
        );
        assert_ne!(
            Some(naive),
            replayed,
            "the pending Stop makes the saved hash differ from playback"
        );
    }

    #[test]
    fn a_loaded_clean_inbox_records_a_verifiable_sample() {
        let seed = 0xBEEF;
        let mut game = Game::new(seed);
        for _ in 0..5 {
            game.tick();
        }
        assert!(
            game.pending_commands().next().is_none(),
            "the inbox is empty at the save tick"
        );
        let tick = game.sim().tick;
        let expected = game.checksum();
        let bytes = SaveFile::from_snapshot(seed, tick, &game)
            .to_bytes()
            .expect("encode");

        let (_, recorder) = restore_session(&bytes).expect("restore");
        let replay = recorder.finish();
        assert!(
            replay
                .checksums()
                .iter()
                .any(|(recorded, _)| *recorded == tick),
            "an empty inbox is reproducible and must be sampled"
        );
        let (mismatches, replayed) = replay_check(&replay, tick);
        assert!(
            mismatches.is_empty(),
            "the exported replay verifies, mismatches: {mismatches:?}"
        );
        assert_eq!(
            replayed,
            Some(expected),
            "the recorded sample is positively verified, not merely skipped"
        );
    }
}
