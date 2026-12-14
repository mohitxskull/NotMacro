//! Save/load/replay-export hotkeys and their file I/O.

use notmacro_engine::prelude::{Camera2D, KeyCode, ReplayRecorder, SaveFile};
use notmacro_game::world::Game;

use super::input::{self, FrameInput};
use super::screen::Screen;
use super::state::{AppState, CAMERA_START, REPLAY_PATH, SAVE_PATH};

/// Handles the `F5` / `F9` / `F6` persistence hotkeys outside the title screen.
pub(super) fn handle_hotkeys(state: &mut AppState, input: &FrameInput) {
    if state.screen != Screen::Menu {
        if input::just_pressed(input, &state.prev_keys, KeyCode::F5) {
            save_game(state);
        }
        if input::just_pressed(input, &state.prev_keys, KeyCode::F9) {
            load_game(state);
        }
        if input::just_pressed(input, &state.prev_keys, KeyCode::F6) {
            export_replay(state);
        }
    }
}

/// Writes a save file for the current game (`F5`).
fn save_game(state: &AppState) {
    let save = SaveFile::from_snapshot(state.game.sim().seed, state.game.sim().tick, &state.game);
    let bytes = match save.to_bytes() {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("could not encode {SAVE_PATH}: {error}");
            return;
        }
    };
    if let Err(error) = std::fs::write(SAVE_PATH, bytes) {
        eprintln!("could not write {SAVE_PATH}: {error}");
    }
}

/// Loads a save file, rebuilding the game and the app state (`F9`).
fn load_game(state: &mut AppState) {
    let bytes = match std::fs::read(SAVE_PATH) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("could not read {SAVE_PATH}: {error}");
            return;
        }
    };
    let save = match SaveFile::from_bytes(&bytes) {
        Ok(save) => save,
        Err(error) => {
            eprintln!("could not decode {SAVE_PATH}: {error}");
            return;
        }
    };
    // Restore straight into an empty world: a full `Game::new` would build the
    // map, armies, path graph and fog only to overwrite all of it.
    let game = match Game::from_snapshot(save.seed(), save.payload()) {
        Ok(game) => game,
        Err(error) => {
            eprintln!("could not restore {SAVE_PATH}: {error}");
            return;
        }
    };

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
    let checksum = game.checksum();
    recorder.record_checksum(tick, checksum);

    state.game = game;
    state.recorder = Some(recorder);
    state.replay = None;
    state.playback = None;
    state.screen = Screen::Playing;
    state.camera = Camera2D::new(CAMERA_START, 1.0);
    state.camera_target = CAMERA_START;
    state.drag_start = None;
    state.prev_left = false;
    state.prev_right = false;
}

/// Exports the current or last finished replay (`F6`).
fn export_replay(state: &AppState) {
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
            return;
        }
    };
    if let Err(error) = std::fs::write(REPLAY_PATH, bytes) {
        eprintln!("could not write {REPLAY_PATH}: {error}");
    }
}
