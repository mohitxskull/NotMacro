//! Keyboard and mouse input: held-state controls, ordered pointer gestures
//! and camera pan/zoom.
//!
//! Edges (press/release, taps) come from the ordered event queue in
//! [`super::events`]; this module only reads the engine's held-state snapshot
//! for continuous controls and keeps the pure reducers the frame loop applies.

use notmacro_engine::prelude::{Camera2D, Engine, KeyCode, MouseButton, Vec2};
use notmacro_game::world::{PlayerCommand, MAP_H, MAP_W};

use super::events::Modifiers;
use super::state::{AppState, BuildMode, TILE};

/// Number of 64-bit words in [`KeySet`].
///
/// `KeyCode` is a fieldless enum, so its discriminant is a stable, dense
/// index. 512 bits cover every variant winit defines with room to spare;
/// anything beyond that is simply never reported as held.
const KEY_WORDS: usize = 8;

/// Fixed-size bitset of held keys.
///
/// Unlike a `HashSet` or a `Vec`, this is `Copy`, has no heap allocation and
/// answers `contains` in O(1). It backs the held-state snapshot and the
/// compatibility input the persistence hotkey helper still reads.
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

/// Held-state snapshot for one frame: continuous controls and the UI pointer.
///
/// Mouse buttons here include the engine's one-frame press latch, so a fast
/// click is still visible to the immediate-mode UI. Ordered gesture edges are
/// handled from the event queue, never from this snapshot.
pub(super) struct HeldInput {
    pub(super) mouse: Vec2,
    pub(super) left: bool,

    pub(super) pan: Vec2,
    pub(super) zoom_dir: f32,
}

/// Reads the engine's held-state snapshot.
pub(super) fn read_held(engine: &Engine) -> HeldInput {
    let input = engine.context().input();
    let keys = &input.keys;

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

    HeldInput {
        mouse: Vec2::new(input.mouse_x, input.mouse_y),
        left: input.mouse_left,

        pan,
        zoom_dir,
    }
}

/// One-frame input shaped like the historical snapshot.
///
/// Kept for [`super::persistence_ui`], which still keys the save/load/export
/// hotkeys off [`just_pressed`]. The frame loop feeds it exactly one queued
/// press at a time, against an empty previous set, so a tap is never lost and
/// two taps fire twice.
#[derive(Clone)]
pub(super) struct FrameInput {
    pub(super) keys: KeySet,
}

impl FrameInput {
    /// A snapshot whose only pressed key is `key`.
    pub(super) fn press_only(key: KeyCode) -> Self {
        let mut keys = KeySet::default();
        keys.insert(key);
        Self { keys }
    }
}

/// Whether `key` is in `input` and was not held the frame before.
pub(super) fn just_pressed(input: &FrameInput, previous: &KeySet, key: KeyCode) -> bool {
    input.keys.contains(key) && !previous.contains(key)
}

pub(super) fn world_to_tile(p: Vec2) -> (i32, i32) {
    ((p.x / TILE).floor() as i32, (p.y / TILE).floor() as i32)
}

/// How quickly the camera catches up with its target, in `1/second`.
const CAMERA_SMOOTH_RATE: f32 = 12.0;
/// World-space travel below which a left press+release is a click, not a drag.
const DRAG_THRESHOLD: f32 = TILE * 0.5;
/// Zoom per wheel line: one notch multiplies zoom by `e^WHEEL_ZOOM_RATE = 1.1`.
const WHEEL_ZOOM_RATE: f32 = 0.095_310_18; // ln(1.1)
/// Keyboard zoom rate, in natural-log units per second.
const KEY_ZOOM_RATE: f32 = 1.5;

/// World-space extent of the map in pixels.
fn map_max() -> Vec2 {
    Vec2::new(MAP_W as f32 * TILE, MAP_H as f32 * TILE)
}

/// Exponential zoom factor for one frame.
///
/// The exponent is additive, so opposite wheel steps cancel exactly
/// (`exp(a) * exp(-a) == 1` up to float rounding), a batch of ten negative
/// steps is `exp(-10a)`, far from zero, and keyboard zoom over a fixed elapsed
/// time `T` is the same at any frame rate (`exp(r*T/n)^n == exp(r*T)`).
pub(super) fn zoom_factor(wheel: f32, key_dir: f32, dt: f32) -> f32 {
    (wheel * WHEEL_ZOOM_RATE + key_dir * KEY_ZOOM_RATE * dt).exp()
}

/// Range of camera centres that keeps the visible rectangle on `size`.
///
/// An axis whose viewport is wider than the map collapses to the map centre,
/// so a zoomed-out view is centred instead of pinned to an edge.
fn axis_bounds(size: f32, half: f32) -> (f32, f32) {
    if size <= half * 2.0 {
        (size * 0.5, size * 0.5)
    } else {
        (half, size - half)
    }
}

/// Inclusive centre bounds for the current zoom and viewport.
fn center_bounds(zoom: f32, screen: Vec2) -> (Vec2, Vec2) {
    let half = screen * 0.5 / zoom.max(1.0e-4);
    let max = map_max();
    let (min_x, max_x) = axis_bounds(max.x, half.x);
    let (min_y, max_y) = axis_bounds(max.y, half.y);
    (Vec2::new(min_x, min_y), Vec2::new(max_x, max_y))
}

/// Applies one mouse transition to the gesture state.
///
/// The press position and modifiers are the ones carried by the transition,
/// never the latest cursor: a left press starts a drag at that world point, a
/// left release ends it (a marquee when it travelled far enough, otherwise a
/// click on the pressed tile), and a right press issues a move or attack-move
/// from the press tile using the Shift state at press time.
pub(super) fn apply_pointer(
    drag_start: &mut Option<Vec2>,
    button: MouseButton,
    pressed: bool,
    position: Vec2,
    modifiers: Modifiers,
    camera: &Camera2D,
    viewport: Vec2,
) -> Option<PlayerCommand> {
    let world = camera.screen_to_world(position.x, position.y, viewport.x, viewport.y);
    match (button, pressed) {
        (MouseButton::Left, true) => {
            *drag_start = Some(world);
            None
        }
        (MouseButton::Left, false) => {
            let start = drag_start.take()?;
            let (x0, y0) = world_to_tile(start);
            if (world - start).length() >= DRAG_THRESHOLD {
                let (x1, y1) = world_to_tile(world);
                Some(PlayerCommand::Select { x0, y0, x1, y1 })
            } else {
                Some(PlayerCommand::Select {
                    x0,
                    y0,
                    x1: x0,
                    y1: y0,
                })
            }
        }
        (MouseButton::Right, true) => {
            // A right click cancels any marquee in progress, in stream order.
            *drag_start = None;
            let (x, y) = world_to_tile(world);
            Some(if modifiers.shift {
                PlayerCommand::AttackMove { x, y }
            } else {
                PlayerCommand::Move { x, y }
            })
        }
        _ => None,
    }
}

/// Applies one mouse transition while a build mode is active.
///
/// A left press starts the click and a left release on (near) the same world
/// point issues [`PlayerCommand::Build`] at the release tile. Other buttons and
/// long drags are ignored, and the mode stays active so several buildings can
/// be placed until Escape cancels it. The simulation still validates cost,
/// bounds and occupancy.
pub(super) fn apply_build_pointer(
    mode: BuildMode,
    drag_start: &mut Option<Vec2>,
    button: MouseButton,
    pressed: bool,
    position: Vec2,
    camera: &Camera2D,
    viewport: Vec2,
) -> Option<PlayerCommand> {
    if button != MouseButton::Left {
        return None;
    }
    let world = camera.screen_to_world(position.x, position.y, viewport.x, viewport.y);
    if pressed {
        *drag_start = Some(world);
        return None;
    }
    let start = drag_start.take()?;
    if (world - start).length() >= DRAG_THRESHOLD {
        return None;
    }
    let (x, y) = world_to_tile(world);
    Some(PlayerCommand::Build {
        x,
        y,
        kind: mode.kind_code(),
    })
}

/// Pans and zooms the camera from this frame's input, clamps its visible
/// rectangle to the map and hands it to the renderer.
///
/// Pan moves a smoothing target; the camera eases toward it. Zoom is anchored
/// at the mouse cursor, so the world point under the pointer stays put.
pub(super) fn update_camera(state: &mut AppState, held: &HeldInput, dtf: f32, screen: Vec2) {
    let factor = zoom_factor(0.0, held.zoom_dir, dtf);
    if (factor - 1.0).abs() > f32::EPSILON {
        state.camera.zoom_at(factor, held.mouse, screen);
        // Zoom re-anchors the camera around the cursor; keep the smoothing
        // target with it so the camera does not drift away from the pointer.
        state.camera_target = state.camera.position();
    }
    if held.pan != Vec2::ZERO {
        state.camera_target += held.pan.normalize() * 600.0 * dtf / state.camera.effective_zoom();
    }
    let bounds = center_bounds(state.camera.effective_zoom(), screen);
    state.camera_target = state.camera_target.clamp(bounds.0, bounds.1);
    state
        .camera
        .smooth_toward(state.camera_target, dtf, CAMERA_SMOOTH_RATE);
    state
        .camera
        .set_position(state.camera.position().clamp(bounds.0, bounds.1));
    state.renderer.set_camera(state.camera);
}

/// Applies one wheel transition to the camera at its place in the stream.
///
/// Anchored at the current cursor like keyboard zoom, with the same
/// exponential factor (no time component). Clamping happens in
/// [`update_camera`], which runs later in the frame.
pub(super) fn apply_wheel_zoom(state: &mut AppState, delta: f32, cursor: Vec2, screen: Vec2) {
    let factor = zoom_factor(delta, 0.0, 0.0);
    if (factor - 1.0).abs() <= f32::EPSILON {
        return;
    }
    state.camera.zoom_at(factor, cursor, screen);
    // Zoom re-anchors the camera around the cursor; keep the smoothing target
    // with it so the camera does not drift away from the pointer.
    state.camera_target = state.camera.position();
}

#[cfg(test)]
mod tests;
