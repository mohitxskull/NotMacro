//! Fog-of-war rendering: per-tile state and merged run quads.

use notmacro_engine::renderer::{DrawCommand, Renderer};
use notmacro_game::world::Game;

use super::super::TILE;
use super::LAYER_UI;

/// Fog state of one tile: 0 clear, 1 explored-but-out-of-sight, 2 unexplored.
pub(super) fn fog_state(game: &Game, x: i32, y: i32) -> u8 {
    if !game.is_explored(x, y) {
        2
    } else if !game.is_visible(x, y) {
        1
    } else {
        0
    }
}

fn fog_color(state: u8) -> [f32; 4] {
    if state == 2 {
        [0.0, 0.0, 0.0, 1.0]
    } else {
        [0.25, 0.25, 0.3, 0.85]
    }
}

/// Splits `len` items into runs of equal state.
///
/// `state_at` reports the state of an index and `emit` receives
/// `(start, length, state)`. No allocation: the only fog pass walks one row at
/// a time and submits a quad per run.
fn for_each_run(len: i32, mut state_at: impl FnMut(i32) -> u8, mut emit: impl FnMut(i32, i32, u8)) {
    if len <= 0 {
        return;
    }
    let mut start = 0;
    let mut current = state_at(0);
    for index in 1..len {
        let state = state_at(index);
        if state != current {
            emit(start, index - start, current);
            start = index;
            current = state;
        }
    }
    emit(start, len - start, current);
}

pub(super) fn draw_fog_runs(
    game: &Game,
    renderer: &mut Renderer,
    min_x: i32,
    max_x: i32,
    min_y: i32,
    max_y: i32,
) {
    let width = max_x - min_x + 1;
    for ty in min_y..=max_y {
        for_each_run(
            width,
            |offset| fog_state(game, min_x + offset, ty),
            |start, len, state| submit_fog_run(renderer, min_x + start, len, ty, state),
        );
    }
}

fn submit_fog_run(renderer: &mut Renderer, start: i32, len: i32, ty: i32, state: u8) {
    if state == 0 {
        return;
    }
    let width = len as f32 * TILE;
    renderer.submit(DrawCommand::Rect {
        x: start as f32 * TILE + width * 0.5,
        y: ty as f32 * TILE + TILE * 0.5,
        w: width,
        h: TILE,
        rotation: 0.0,
        color: fog_color(state),
        layer: LAYER_UI,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fog_runs_cover_every_tile_exactly_once() {
        // The run merger is the single fog pass: lengths must sum to the row
        // and adjacent equal states must be merged.
        let states = [0u8, 0, 1, 1, 1, 2, 0, 2];
        let mut runs = Vec::new();
        for_each_run(
            states.len() as i32,
            |index| states[index as usize],
            |start, len, state| runs.push((start, len, state)),
        );
        assert_eq!(
            runs,
            vec![(0, 2, 0), (2, 3, 1), (5, 1, 2), (6, 1, 0), (7, 1, 2)]
        );
        assert_eq!(
            runs.iter().map(|(_, len, _)| len).sum::<i32>(),
            states.len() as i32
        );
    }
}
