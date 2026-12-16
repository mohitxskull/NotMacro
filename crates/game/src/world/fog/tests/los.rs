//! Line-of-sight tests: shadowcasting against a brute-force raycast.

use crate::world::fog::los::collect_visible_tiles;
use crate::world::fog::VISION;
use crate::world::map::{in_bounds, tile_index, MAP_H, MAP_W};
use notmacro_engine::prelude::Position;

#[test]
fn extreme_eye_positions_do_not_overflow() {
    let opaque = |_: i32, _: i32| false;
    for eye in [
        Position::new(i32::MAX, i32::MAX),
        Position::new(i32::MIN, i32::MIN),
        Position::new(i32::MAX, i32::MIN),
        Position::new(i32::MIN, i32::MAX),
    ] {
        let mut out = Vec::new();
        collect_visible_tiles(eye, VISION, &opaque, &mut out);
        assert!(
            out.is_empty(),
            "an off-map eye at ({}, {}) sees nothing",
            eye.x,
            eye.y
        );
    }
}

fn tile_visible_set(eye: Position, radius: i32, walls: &[(i32, i32)]) -> Vec<bool> {
    let mut seen = vec![false; (MAP_W * MAP_H) as usize];
    let mut out = Vec::new();
    let opaque = |x: i32, y: i32| walls.contains(&(x, y));
    collect_visible_tiles(eye, radius, &opaque, &mut out);
    for index in out {
        seen[index] = true;
    }
    seen
}

/// Straightforward reference: cast an integer Bresenham ray at every tile
/// in the radius and keep it when no earlier tile on the line occludes.
fn brute_force(eye: Position, radius: i32, walls: &[(i32, i32)]) -> Vec<bool> {
    let mut seen = vec![false; (MAP_W * MAP_H) as usize];
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            if dx * dx + dy * dy > radius * radius {
                continue;
            }
            let tx = eye.x + dx;
            let ty = eye.y + dy;
            if !in_bounds(tx, ty) {
                continue;
            }
            if ray_clear(eye.x, eye.y, tx, ty, walls) {
                seen[tile_index(tx, ty)] = true;
            }
        }
    }
    seen
}

/// Whether the Bresenham line from `(x0, y0)` to `(x1, y1)` hits no wall
/// before its target tile (the target itself may be a wall).
fn ray_clear(x0: i32, y0: i32, x1: i32, y1: i32, walls: &[(i32, i32)]) -> bool {
    let dx = (x1 - x0).abs();
    let dy = -(y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    let (mut x, mut y) = (x0, y0);
    while (x, y) != (x1, y1) {
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x += sx;
        }
        if e2 <= dx {
            err += dx;
            y += sy;
        }
        if (x, y) != (x1, y1) && walls.contains(&(x, y)) {
            return false;
        }
    }
    true
}

fn count_true(tiles: &[bool]) -> usize {
    tiles.iter().filter(|seen| **seen).count()
}

#[test]
fn open_area_is_fully_visible() {
    let eye = Position::new(20, 20);
    let seen = tile_visible_set(eye, 8, &[]);
    let expected: usize = (-8..=8)
        .flat_map(|dy| (-8..=8).map(move |dx| (dx, dy)))
        .filter(|(dx, dy)| dx * dx + dy * dy <= 64)
        .count();
    assert_eq!(count_true(&seen), expected);
    for dy in -8..=8 {
        for dx in -8..=8 {
            if dx * dx + dy * dy <= 64 {
                assert!(seen[tile_index(eye.x + dx, eye.y + dy)], "({dx}, {dy})");
            }
        }
    }
}

#[test]
fn wall_blocks_sight_behind_it() {
    let eye = Position::new(10, 10);
    let walls: Vec<(i32, i32)> = (0..40).map(|y| (13, y)).collect();
    let seen = tile_visible_set(eye, 10, &walls);

    assert!(seen[tile_index(13, 10)], "the wall itself is visible");
    assert!(seen[tile_index(12, 10)], "the tile in front is visible");
    for x in 14..=20 {
        assert!(!seen[tile_index(x, 10)], "({x}, 10) is behind the wall");
    }
}

#[test]
fn diagonal_corner_behaves_sanely() {
    // A diagonal wall through the eye's diagonal: a fully enclosed cell
    // must stay hidden, while the wall tiles themselves are visible.
    let eye = Position::new(10, 10);
    let walls = [(11, 10), (10, 11), (11, 11)];
    let seen = tile_visible_set(eye, 5, &walls);
    assert!(seen[tile_index(11, 10)]);
    assert!(seen[tile_index(10, 11)]);
    assert!(!seen[tile_index(12, 12)], "diagonal corner leaks through");

    // Symmetric occluders produce a mirror-symmetric result.
    let left = tile_visible_set(eye, 6, &[(12, 9), (12, 10), (12, 11)]);
    let right = tile_visible_set(eye, 6, &[(8, 9), (8, 10), (8, 11)]);
    for dy in -6..=6 {
        for dx in -6..=6 {
            if dx * dx + dy * dy > 36 {
                continue;
            }
            assert_eq!(
                left[tile_index(eye.x + dx, eye.y + dy)],
                right[tile_index(eye.x - dx, eye.y + dy)],
                "asymmetric at ({dx}, {dy})"
            );
        }
    }
}

#[test]
fn shadowcasting_matches_brute_force_raycast() {
    let eye = Position::new(32, 32);
    let scenarios: [(&str, Vec<(i32, i32)>); 3] = [
        ("open", Vec::new()),
        ("full wall", (0..=64).map(|y| (35, y)).collect()),
        (
            "double wall",
            (0..=64)
                .flat_map(|y| [(30, y), (34, y)])
                .collect::<Vec<_>>(),
        ),
    ];
    for (name, walls) in scenarios {
        for radius in [3, 6, 10] {
            let shadow = tile_visible_set(eye, radius, &walls);
            let reference = brute_force(eye, radius, &walls);
            // The wall faces themselves are lit by shadowcasting, while a
            // strict ray reference can hide one wall tile behind another
            // along the same line. What matters is open-space visibility:
            // both must agree exactly there.
            for dy in -radius..=radius {
                for dx in -radius..=radius {
                    if dx * dx + dy * dy > radius * radius {
                        continue;
                    }
                    let (x, y) = (eye.x + dx, eye.y + dy);
                    if walls.contains(&(x, y)) {
                        continue;
                    }
                    let index = tile_index(x, y);
                    assert_eq!(
                        shadow[index], reference[index],
                        "{name} at radius {radius}, offset ({dx}, {dy})"
                    );
                }
            }
        }
    }
}
