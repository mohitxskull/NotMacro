//! Keyboard and mouse input: camera pan/zoom plus selection and move orders.

use notmacro_engine::glam::Vec2;
use notmacro_engine::Engine;
use notmacro_engine::KeyCode;
use notmacro_game::world::{PlayerCommand, MAP_H, MAP_W};

use super::{AppState, TILE};

/// Number of 64-bit words in [`KeySet`].
///
/// `KeyCode` is a fieldless enum, so its discriminant is a stable, dense
/// index. 512 bits cover every variant winit defines with room to spare;
/// anything beyond that is simply never reported as held.
const KEY_WORDS: usize = 8;

/// Fixed-size bitset of held keys.
///
/// Unlike a `HashSet` or a `Vec`, this is `Copy`, has no heap allocation and
/// answers `contains` in O(1). The frame input and the previous frame's keys
/// are both one of these, so edge detection costs no allocation.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct KeySet {
    words: [u64; KEY_WORDS],
}

impl KeySet {
    fn insert(&mut self, key: KeyCode) {
        let index = key as usize;
        if index < KEY_WORDS * 64 {
            self.words[index / 64] |= 1 << (index % 64);
        }
    }

    pub(super) fn contains(&self, key: KeyCode) -> bool {
        let index = key as usize;
        index < KEY_WORDS * 64 && self.words[index / 64] & (1 << (index % 64)) != 0
    }
}

/// Input snapshot copied out of the engine so the borrow ends before we touch
/// other engine fields (e.g. the scroll accumulator).
#[derive(Clone)]
pub(super) struct FrameInput {
    pub(super) mouse_x: f32,
    pub(super) mouse_y: f32,
    pub(super) left: bool,
    pub(super) right: bool,
    /// Held keys this frame, used for edge-triggered hotkeys.
    pub(super) keys: KeySet,
    pan: Vec2,
    zoom_dir: f32,
}

/// Whether `key` went down this frame and was not held last frame.
pub(super) fn just_pressed(input: &FrameInput, previous: &KeySet, key: KeyCode) -> bool {
    input.keys.contains(key) && !previous.contains(key)
}

pub(super) fn read_input(engine: &Engine) -> FrameInput {
    let input = &engine.context.input;
    let keys = &input.keys;
    let mut held = KeySet::default();
    for &key in keys {
        held.insert(key);
    }

    let mut pan = Vec2::ZERO;
    if keys.contains(&KeyCode::KeyW) || keys.contains(&KeyCode::ArrowUp) {
        pan.y -= 1.0;
    }
    if keys.contains(&KeyCode::KeyS) || keys.contains(&KeyCode::ArrowDown) {
        pan.y += 1.0;
    }
    if keys.contains(&KeyCode::KeyA) || keys.contains(&KeyCode::ArrowLeft) {
        pan.x -= 1.0;
    }
    if keys.contains(&KeyCode::KeyD) || keys.contains(&KeyCode::ArrowRight) {
        pan.x += 1.0;
    }

    let mut zoom_dir = 0.0;
    if keys.contains(&KeyCode::Equal) || keys.contains(&KeyCode::NumpadAdd) {
        zoom_dir += 1.0;
    }
    if keys.contains(&KeyCode::Minus) || keys.contains(&KeyCode::NumpadSubtract) {
        zoom_dir -= 1.0;
    }

    FrameInput {
        mouse_x: input.mouse_x,
        mouse_y: input.mouse_y,
        left: input.mouse_left,
        right: input.mouse_right,
        keys: held,
        pan,
        zoom_dir,
    }
}

pub(super) fn world_to_tile(p: Vec2) -> (i32, i32) {
    ((p.x / TILE).floor() as i32, (p.y / TILE).floor() as i32)
}

/// How quickly the camera catches up with its target, in `1/second`.
const CAMERA_SMOOTH_RATE: f32 = 12.0;

/// World-space extent of the map in pixels.
fn map_max() -> Vec2 {
    Vec2::new(MAP_W as f32 * TILE, MAP_H as f32 * TILE)
}

/// Clamps a world-space point to the map rectangle.
fn clamp_to_map(position: Vec2) -> Vec2 {
    position.clamp(Vec2::ZERO, map_max())
}

/// Pans and zooms the camera from this frame's input, clamps it to the map and
/// hands it to the renderer.
///
/// Pan moves a smoothing target; the camera eases toward it. Zoom is anchored
/// at the mouse cursor, so the world point under the pointer stays put.
pub(super) fn update_camera(
    state: &mut AppState,
    input: &FrameInput,
    wheel: f32,
    dtf: f32,
    screen: Vec2,
) {
    let zoom_dir = input.zoom_dir + wheel;
    if zoom_dir != 0.0 {
        let cursor = Vec2::new(input.mouse_x, input.mouse_y);
        state.camera.zoom_at(1.0 + zoom_dir * 0.1, cursor, screen);
        // Zoom re-anchors the camera around the cursor; keep the smoothing
        // target with it so the camera does not drift away from the pointer.
        state.camera_target = state.camera.position;
    }
    if input.pan != Vec2::ZERO {
        state.camera_target += input.pan.normalize() * 600.0 * dtf / state.camera.zoom;
    }
    state.camera_target = clamp_to_map(state.camera_target);
    state
        .camera
        .smooth_toward(state.camera_target, dtf, CAMERA_SMOOTH_RATE);
    state.camera.clamp_position(Vec2::ZERO, map_max());
    state.renderer.set_camera(state.camera);
}

/// Handles mouse-button edges: left drag selects a rectangle, right click
/// issues a move order, both in tile coordinates.
///
/// Nothing is applied here: the commands are returned so the caller can queue
/// them on the game (and record them for the replay) in input order.
pub(super) fn handle_pointer(
    state: &mut AppState,
    input: &FrameInput,
    cursor_world: Vec2,
) -> Vec<PlayerCommand> {
    let mut commands = Vec::new();
    if input.left && !state.prev_left {
        state.drag_start = Some(cursor_world);
    }
    if !input.left && state.prev_left {
        if let Some(start) = state.drag_start.take() {
            let (x0, y0) = world_to_tile(start);
            let (x1, y1) = world_to_tile(cursor_world);
            commands.push(PlayerCommand::Select { x0, y0, x1, y1 });
        }
    }
    if input.right && !state.prev_right {
        let (x, y) = world_to_tile(cursor_world);
        let attack_move =
            input.keys.contains(KeyCode::ShiftLeft) || input.keys.contains(KeyCode::ShiftRight);
        commands.push(if attack_move {
            PlayerCommand::AttackMove { x, y }
        } else {
            PlayerCommand::Move { x, y }
        });
    }
    commands
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_set_is_a_compact_o1_membership_test() {
        let mut keys = KeySet::default();
        assert!(!keys.contains(KeyCode::KeyW));
        keys.insert(KeyCode::KeyW);
        keys.insert(KeyCode::ShiftLeft);
        assert!(keys.contains(KeyCode::KeyW));
        assert!(keys.contains(KeyCode::ShiftLeft));
        assert!(!keys.contains(KeyCode::KeyS));
        // `Copy`: taking the previous frame's set does not clear this one.
        let previous = keys;
        assert!(previous.contains(KeyCode::KeyW));
        assert!(keys.contains(KeyCode::KeyW));
    }

    #[test]
    fn map_clamp_keeps_the_camera_on_the_map() {
        assert_eq!(clamp_to_map(Vec2::new(-1.0, -1.0)), Vec2::ZERO);
        let max = map_max();
        assert_eq!(clamp_to_map(max + Vec2::splat(10.0)), max);
        let inside = Vec2::new(123.0, 456.0);
        assert_eq!(clamp_to_map(inside), inside);
    }
}
