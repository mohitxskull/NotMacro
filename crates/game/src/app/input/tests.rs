//! Unit tests for the input reducers and the camera helpers.

use notmacro_engine::prelude::{Camera2D, KeyCode, MouseButton, Vec2};
use notmacro_game::world::{Game, PlayerCommand, BUILD_BARRACKS, PLAYER_TEAM};

use super::{apply_build_pointer, apply_pointer, center_bounds, map_max, zoom_factor, KeySet};
use crate::app::events::{InputEvent, InputQueue, Modifiers};
use crate::app::state::{BuildMode, TILE};

fn modifiers(shift: bool) -> Modifiers {
    Modifiers {
        shift,
        ..Modifiers::default()
    }
}

#[test]
fn key_set_is_a_compact_o1_membership_test() {
    let mut keys = KeySet::default();
    assert!(!keys.contains(KeyCode::KeyW));
    keys.insert(KeyCode::KeyW);
    keys.insert(KeyCode::ShiftLeft);
    assert!(keys.contains(KeyCode::KeyW));
    assert!(keys.contains(KeyCode::ShiftLeft));
    assert!(!keys.contains(KeyCode::KeyS));
    // `Copy`: taking `keys` by value does not clear it.
    let copy = keys;
    assert!(copy.contains(KeyCode::KeyW));
    assert!(keys.contains(KeyCode::KeyW));
}

#[test]
fn camera_bounds_keep_the_visible_rectangle_on_the_map() {
    let max = map_max();
    // A small viewport clamps the centre one half-viewport from the edge.
    let screen = Vec2::new(800.0, 600.0);
    let (min, max_center) = center_bounds(1.0, screen);
    assert_eq!(min, Vec2::new(400.0, 300.0));
    assert_eq!(max_center, max - Vec2::new(400.0, 300.0));
    // A viewport larger than the map centres each axis on it.
    let huge = Vec2::new(max.x * 2.0, max.y * 2.0);
    let (min, max_center) = center_bounds(1.0, huge);
    assert_eq!(min, max * 0.5);
    assert_eq!(max_center, max * 0.5);
}

#[test]
fn a_queued_left_down_move_up_is_one_drag_from_the_press_point() {
    let camera = Camera2D::new(Vec2::ZERO, 1.0);
    let viewport = Vec2::new(800.0, 600.0);
    let mut queue = InputQueue::new();
    queue.push(InputEvent::Pointer {
        button: MouseButton::Left,
        pressed: true,
        position: Vec2::new(400.0, 300.0),
        modifiers: Modifiers::default(),
    });
    queue.push(InputEvent::Pointer {
        button: MouseButton::Left,
        pressed: false,
        position: Vec2::new(440.0, 330.0),
        modifiers: Modifiers::default(),
    });

    let commands = drain(&mut queue, &camera, viewport);
    assert_eq!(commands.len(), 1, "one press+release is one command");
    assert_eq!(
        commands[0],
        PlayerCommand::Select {
            x0: 0,
            y0: 0,
            x1: 1,
            y1: 0,
        }
    );
}

#[test]
fn a_short_drag_is_a_click_on_the_pressed_tile() {
    let camera = Camera2D::new(Vec2::ZERO, 1.0);
    let viewport = Vec2::new(800.0, 600.0);
    let mut drag = None;
    // World (30, 30) is in tile (0, 0); the release crosses into tile (1, 1)
    // while staying below the drag threshold in world space.
    let press = Vec2::new(430.0, 330.0);
    apply_pointer(
        &mut drag,
        MouseButton::Left,
        true,
        press,
        Modifiers::default(),
        &camera,
        viewport,
    );
    let command = apply_pointer(
        &mut drag,
        MouseButton::Left,
        false,
        press + Vec2::new(4.0, 4.0),
        Modifiers::default(),
        &camera,
        viewport,
    );
    assert_eq!(
        command,
        Some(PlayerCommand::Select {
            x0: 0,
            y0: 0,
            x1: 0,
            y1: 0,
        }),
        "below the threshold the press tile is selected, not the release tile"
    );
}

/// Resolves one left click at world point `world` through the build reducer.
fn build_click(mode: BuildMode, world: Vec2) -> Option<PlayerCommand> {
    let camera = Camera2D::new(Vec2::ZERO, 1.0);
    let viewport = Vec2::new(800.0, 600.0);
    // The camera centres the viewport on its position.
    let position = world + viewport * 0.5;
    let mut drag = None;
    assert_eq!(
        apply_build_pointer(
            mode,
            &mut drag,
            MouseButton::Left,
            true,
            position,
            &camera,
            viewport,
        ),
        None
    );
    apply_build_pointer(
        mode,
        &mut drag,
        MouseButton::Left,
        false,
        position,
        &camera,
        viewport,
    )
}

#[test]
fn build_mode_click_spends_spawns_and_rejects_an_occupied_tile() {
    let mut game = Game::new(5);
    // Find a tile the simulation itself considers buildable.
    let (x, y) = (0..64)
        .flat_map(|y| (0..64).map(move |x| (x, y)))
        .find(|&(x, y)| game.can_build_at(x, y, BUILD_BARRACKS))
        .expect("a free buildable tile near the corner");
    let center = Vec2::new(x as f32 * TILE + TILE * 0.5, y as f32 * TILE + TILE * 0.5);

    let command = build_click(BuildMode::Barracks, center).expect("a click issues Build");
    assert_eq!(
        command,
        PlayerCommand::Build {
            x,
            y,
            kind: BUILD_BARRACKS
        }
    );

    let buildings = game.building_count(PLAYER_TEAM);
    let minerals = game.resources(PLAYER_TEAM).minerals();
    game.push_command(command);
    game.tick();
    assert_eq!(game.building_count(PLAYER_TEAM), buildings + 1, "spawns");
    assert!(
        game.resources(PLAYER_TEAM).minerals() < minerals,
        "a successful build spends"
    );

    // The same tile is now occupied: the binding still issues the command,
    // but the simulation rejects it without spending.
    let occupied = build_click(BuildMode::Barracks, center).expect("a click issues Build");
    let buildings = game.building_count(PLAYER_TEAM);
    let minerals = game.resources(PLAYER_TEAM).minerals();
    game.push_command(occupied);
    game.tick();
    assert_eq!(game.building_count(PLAYER_TEAM), buildings, "no spawn");
    assert_eq!(
        game.resources(PLAYER_TEAM).minerals(),
        minerals,
        "a rejected build must not spend"
    );
}

/// Drains a queue the way the frame loop does for pointer transitions.
fn drain(queue: &mut InputQueue, camera: &Camera2D, viewport: Vec2) -> Vec<PlayerCommand> {
    let mut drag = None;
    let mut commands = Vec::new();
    while let Some(event) = queue.pop() {
        match event {
            InputEvent::Pointer {
                button,
                pressed,
                position,
                modifiers,
            } => {
                if let Some(command) = apply_pointer(
                    &mut drag, button, pressed, position, modifiers, camera, viewport,
                ) {
                    commands.push(command);
                }
            }
            InputEvent::Focused(false) => drag = None,
            _ => {}
        }
    }
    commands
}

#[test]
fn a_shift_release_after_the_press_does_not_change_attack_move() {
    let camera = Camera2D::new(Vec2::ZERO, 1.0);
    let viewport = Vec2::new(800.0, 600.0);
    let mut queue = InputQueue::new();
    // The right press is queued with Shift held...
    queue.push(InputEvent::Pointer {
        button: MouseButton::Right,
        pressed: true,
        position: Vec2::new(400.0, 300.0),
        modifiers: modifiers(true),
    });
    // ...and Shift is released before the frame drains the queue.
    queue.push(InputEvent::ModifiersChanged(modifiers(false)));
    assert_eq!(
        drain(&mut queue, &camera, viewport),
        vec![PlayerCommand::AttackMove { x: 0, y: 0 }]
    );
}

#[test]
fn focus_loss_cancels_the_drag_and_drops_the_held_press() {
    let camera = Camera2D::new(Vec2::ZERO, 1.0);
    let viewport = Vec2::new(800.0, 600.0);
    let mut queue = InputQueue::new();
    queue.push(InputEvent::Pointer {
        button: MouseButton::Left,
        pressed: true,
        position: Vec2::new(400.0, 300.0),
        modifiers: Modifiers::default(),
    });
    queue.push(InputEvent::Focused(false));
    // The release is delivered even though focus is gone; it must not turn
    // into a selection for a drag the user never finished.
    queue.push(InputEvent::Pointer {
        button: MouseButton::Left,
        pressed: false,
        position: Vec2::new(500.0, 400.0),
        modifiers: Modifiers::default(),
    });
    assert!(drain(&mut queue, &camera, viewport).is_empty());
}

#[test]
fn opposite_wheel_steps_cancel() {
    let zoom_in = zoom_factor(1.0, 0.0, 0.0);
    let zoom_out = zoom_factor(-1.0, 0.0, 0.0);
    assert!((zoom_in * zoom_out - 1.0).abs() < 1e-6);
    assert!((zoom_factor(1.0 - 1.0, 0.0, 0.0) - 1.0).abs() < f32::EPSILON);
}

#[test]
fn ten_negative_wheel_steps_are_not_zero() {
    let factor = zoom_factor(-10.0, 0.0, 0.0);
    assert!(factor > 0.0, "exponential zoom can never reach zero");
    assert!(
        (factor - 1.0).abs() > 0.1,
        "the batch must actually zoom out"
    );
}

#[test]
fn a_wheel_burst_returns_the_camera_to_its_zoom() {
    let mut camera = Camera2D::new(Vec2::ZERO, 1.0);
    let viewport = Vec2::new(800.0, 600.0);
    let cursor = Vec2::new(123.0, 456.0);
    let original = camera.zoom();
    for _ in 0..3 {
        camera.zoom_at(zoom_factor(1.0, 0.0, 0.0), cursor, viewport);
    }
    for _ in 0..3 {
        camera.zoom_at(zoom_factor(-1.0, 0.0, 0.0), cursor, viewport);
    }
    assert!((camera.zoom() - original).abs() < 1e-5);
}

#[test]
fn keyboard_zoom_is_frame_rate_independent() {
    let total = 0.5;
    let single = zoom_factor(0.0, 1.0, total);
    for fps in [15usize, 60, 144] {
        let dt = total / fps as f32;
        let mut product = 1.0;
        for _ in 0..fps {
            product *= zoom_factor(0.0, 1.0, dt);
        }
        assert!(
            (product - single).abs() < 1e-4,
            "{fps} FPS gave {product}, one frame gave {single}"
        );
    }
}

/// Replays a timestamped transition list at a frame rate and returns the
/// issued commands.
fn run_at(events: &[(f64, InputEvent)], fps: f64) -> Vec<PlayerCommand> {
    let camera = Camera2D::new(Vec2::ZERO, 1.0);
    let viewport = Vec2::new(800.0, 600.0);
    let mut drag = None;
    let mut commands = Vec::new();
    let mut index = 0;
    let mut frame_end = 1.0 / fps;
    while index < events.len() {
        while index < events.len() && events[index].0 < frame_end {
            match &events[index].1 {
                InputEvent::Pointer {
                    button,
                    pressed,
                    position,
                    modifiers,
                } => {
                    if let Some(command) = apply_pointer(
                        &mut drag, *button, *pressed, *position, *modifiers, &camera, viewport,
                    ) {
                        commands.push(command);
                    }
                }
                InputEvent::Focused(false) => drag = None,
                _ => {}
            }
            index += 1;
        }
        frame_end += 1.0 / fps;
    }
    commands
}

#[test]
fn the_same_gesture_is_the_same_commands_at_any_frame_rate() {
    let pointer = |button, pressed, x, y, shift| InputEvent::Pointer {
        button,
        pressed,
        position: Vec2::new(x, y),
        modifiers: modifiers(shift),
    };
    let events = vec![
        (0.10, pointer(MouseButton::Left, true, 400.0, 300.0, false)),
        (0.30, pointer(MouseButton::Left, false, 440.0, 330.0, false)),
        (0.40, pointer(MouseButton::Right, true, 500.0, 320.0, true)),
        (0.45, InputEvent::ModifiersChanged(modifiers(false))),
        (0.60, pointer(MouseButton::Left, true, 420.0, 310.0, false)),
        (0.62, pointer(MouseButton::Left, false, 421.0, 311.0, false)),
    ];
    let reference = run_at(&events, 60.0);
    assert_eq!(reference.len(), 3);
    for fps in [15.0, 60.0, 144.0] {
        assert_eq!(
            run_at(&events, fps),
            reference,
            "{fps} FPS diverged from the reference schedule"
        );
    }
    // The drag uses the press origin, not the release point.
    assert_eq!(
        reference[0],
        PlayerCommand::Select {
            x0: 0,
            y0: 0,
            x1: 1,
            y1: 0,
        }
    );
    assert_eq!(reference[1], PlayerCommand::AttackMove { x: 3, y: 0 });
    assert_eq!(
        reference[2],
        PlayerCommand::Select {
            x0: 0,
            y0: 0,
            x1: 0,
            y1: 0,
        }
    );
    // Keep the tile constant exercised so a map-scale change is noticed.
    assert_eq!(TILE, 32.0);
}
