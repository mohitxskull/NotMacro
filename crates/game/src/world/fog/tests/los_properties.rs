//! Symmetry, exact-reference accuracy and edge-case tests for line of sight.

use crate::world::fog::los::collect_visible_tiles;
use crate::world::fog::VISION;
use crate::world::map::{in_bounds, tile_index, MAP_H, MAP_W};
use notmacro_engine::prelude::{Position, SplitMix64};

// --- Symmetry, exact-reference accuracy and edge cases -----------------------

/// Deterministic random wall map: `percent` of the tiles are opaque.
fn random_walls(seed: u64, percent: u64) -> Vec<bool> {
    let mut rng = SplitMix64::new(seed);
    (0..(MAP_W * MAP_H) as usize)
        .map(|_| rng.next_u64() % 100 < percent)
        .collect()
}

/// Visibility grid for a wall map.
fn visible_from_walls(eye: Position, radius: i32, walls: &[bool]) -> Vec<bool> {
    let mut seen = vec![false; (MAP_W * MAP_H) as usize];
    let mut out = Vec::new();
    let opaque = |x: i32, y: i32| walls[tile_index(x, y)];
    collect_visible_tiles(eye, radius, &opaque, &mut out);
    for index in out {
        seen[index] = true;
    }
    seen
}

/// Exact continuous-ray reference: the segment from the eye centre to the
/// target centre, in doubled coordinates, blocks only when it crosses the
/// interior of a wall tile with positive length (a corner touch is not a
/// block).
///
/// This is the *centre-to-centre* ray, which is the contract symmetric
/// shadowcasting is defined on (it reveals a floor tile exactly when the tile
/// centre sees the origin centre), not "any part of the target tile is
/// visible".
fn exact_ray_clear(ex: i32, ey: i32, tx: i32, ty: i32, walls: &[bool]) -> bool {
    let (x0, y0) = (2 * i64::from(ex) + 1, 2 * i64::from(ey) + 1);
    let (x1, y1) = (2 * i64::from(tx) + 1, 2 * i64::from(ty) + 1);
    let (dx, dy) = (x1 - x0, y1 - y0);
    for y in ey.min(ty)..=ey.max(ty) {
        for x in ex.min(tx)..=ex.max(tx) {
            if (x, y) == (ex, ey) || (x, y) == (tx, ty) || !walls[tile_index(x, y)] {
                continue;
            }
            if segment_crosses_interior(x0, y0, dx, dy, x, y) {
                return false;
            }
        }
    }
    true
}

/// Whether the segment crosses the open interior of tile `(x, y)`.
fn segment_crosses_interior(x0: i64, y0: i64, dx: i64, dy: i64, x: i32, y: i32) -> bool {
    let (lo_x, hi_x) = (2 * i64::from(x), 2 * i64::from(x) + 2);
    let (lo_y, hi_y) = (2 * i64::from(y), 2 * i64::from(y) + 2);

    #[derive(Clone, Copy)]
    struct Frac {
        n: i128,
        d: i128,
    }
    impl Frac {
        fn new(n: i128, d: i128) -> Self {
            if d < 0 {
                Self { n: -n, d: -d }
            } else {
                Self { n, d }
            }
        }
        fn cmp(self, other: Self) -> std::cmp::Ordering {
            (self.n * other.d).cmp(&(other.n * self.d))
        }
    }

    let mut lo = Frac { n: 0, d: 1 };
    let mut hi = Frac { n: 1, d: 1 };
    let mut narrow = |c0: i64, dc: i64, l: i64, h: i64| -> bool {
        if dc == 0 {
            return c0 > l && c0 < h;
        }
        let a = Frac::new((l - c0) as i128, dc as i128);
        let b = Frac::new((h - c0) as i128, dc as i128);
        let (a, b) = if a.cmp(b).is_le() { (a, b) } else { (b, a) };
        if a.cmp(lo).is_gt() {
            lo = a;
        }
        if b.cmp(hi).is_lt() {
            hi = b;
        }
        lo.cmp(hi).is_lt()
    };
    narrow(x0, dx, lo_x, hi_x) && narrow(y0, dy, lo_y, hi_y)
}

/// Mutual visibility over every in-range pair of open tiles in a window.
///
/// The guaranteed property is: for open tiles A and B, both in bounds and
/// within `radius` of each other, A sees B exactly when B sees A. Opaque
/// tiles are excluded because wall visibility is deliberately asymmetric
/// (expansive walls reveal a wall face the wall itself may not see past).
#[test]
fn mutual_visibility_is_symmetric_for_open_tiles() {
    const REGION: i32 = 32;
    let radius = VISION;
    for (seed, percent) in [(1u64, 5u64), (2, 15), (3, 30)] {
        let walls = random_walls(seed, percent);
        // An interior window, a non-corner edge and two map corners: symmetry
        // must hold everywhere, not only in the middle.
        for (origin_x, origin_y) in [(96, 96), (0, 96), (0, 0), (MAP_W - REGION, MAP_H - REGION)] {
            let mut fovs = Vec::new();
            for y in origin_y..origin_y + REGION {
                for x in origin_x..origin_x + REGION {
                    fovs.push(visible_from_walls(Position::new(x, y), radius, &walls));
                }
            }
            let at = |x: i32, y: i32| ((y - origin_y) * REGION + (x - origin_x)) as usize;
            let mut pairs = 0;
            for y in origin_y..origin_y + REGION {
                for x in origin_x..origin_x + REGION {
                    if walls[tile_index(x, y)] {
                        continue;
                    }
                    let a = tile_index(x, y);
                    for ty in (y - radius).max(origin_y)..=(y + radius).min(origin_y + REGION - 1) {
                        for tx in
                            (x - radius).max(origin_x)..=(x + radius).min(origin_x + REGION - 1)
                        {
                            let (dx, dy) = (tx - x, ty - y);
                            if dx * dx + dy * dy > radius * radius || walls[tile_index(tx, ty)] {
                                continue;
                            }
                            let b = tile_index(tx, ty);
                            if b <= a {
                                continue;
                            }
                            pairs += 1;
                            assert_eq!(
                                fovs[at(x, y)][b],
                                fovs[at(tx, ty)][a],
                                "seed {seed}: ({x}, {y}) and ({tx}, {ty}) disagree"
                            );
                        }
                    }
                }
            }
            assert!(pairs > 0, "seed {seed}: no open pairs to check");
        }
    }
}

/// Accuracy against the exact continuous-ray reference.
///
/// Symmetric shadowcasting models floors as points and walls as diamonds, so it
/// is deliberately *permissive* around corners: it may reveal a tile the exact
/// centre ray misses (a leak), but it must never hide one an exact ray reaches
/// (a hole) - that is the over-shadow bug this change removes. The leak budget
/// is 1/4 of the open in-range tiles; the measured rate on these maps is under
/// 1/8, so the budget catches a real regression without pinning exact output.
#[test]
fn matches_exact_ray_reference_within_tolerance() {
    let radius = VISION;
    let (mut total, mut leaks, mut holes) = (0usize, 0usize, 0usize);
    for (seed, percent) in [(11u64, 5u64), (12, 15), (13, 30)] {
        let walls = random_walls(seed, percent);
        for ey in (16..MAP_H - 16).step_by(29) {
            for ex in (16..MAP_W - 16).step_by(29) {
                let seen = visible_from_walls(Position::new(ex, ey), radius, &walls);
                for dy in -radius..=radius {
                    for dx in -radius..=radius {
                        if dx * dx + dy * dy > radius * radius {
                            continue;
                        }
                        let (tx, ty) = (ex + dx, ey + dy);
                        if !in_bounds(tx, ty) || walls[tile_index(tx, ty)] {
                            continue;
                        }
                        total += 1;
                        let reference = exact_ray_clear(ex, ey, tx, ty, &walls);
                        let algorithm = seen[tile_index(tx, ty)];
                        if algorithm && !reference {
                            leaks += 1;
                        }
                        if !algorithm && reference {
                            holes += 1;
                        }
                    }
                }
            }
        }
    }
    assert_eq!(
        holes, 0,
        "the algorithm hid {holes} exactly reachable tiles"
    );
    assert!(
        leaks * 4 <= total,
        "{leaks} leaks out of {total} open in-range tiles exceeds the budget"
    );
}

#[test]
fn radius_and_map_edge_cases() {
    let open = |_: i32, _: i32| false;
    let mut out = Vec::new();

    // Radius 0: only the eye tile.
    collect_visible_tiles(Position::new(10, 10), 0, &open, &mut out);
    assert_eq!(out, vec![tile_index(10, 10)]);

    // Radius 1: the eye plus its four cardinal neighbours (Euclidean disc).
    collect_visible_tiles(Position::new(10, 10), 1, &open, &mut out);
    assert_eq!(out.len(), 5);
    for (dx, dy) in [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)] {
        assert!(out.contains(&tile_index(10 + dx, 10 + dy)), "({dx}, {dy})");
    }
    assert!(
        !out.contains(&tile_index(11, 11)),
        "diagonals are out of range"
    );

    // Map corner: every revealed tile stays in bounds and inside the radius,
    // sorted without duplicates.
    collect_visible_tiles(Position::new(0, 0), VISION, &open, &mut out);
    assert!(!out.is_empty());
    for pair in out.windows(2) {
        assert!(pair[0] < pair[1], "output must be sorted and unique");
    }
    for &index in &out {
        let x = (index % MAP_W as usize) as i32;
        let y = (index / MAP_W as usize) as i32;
        assert!(in_bounds(x, y));
        assert!(x * x + y * y <= VISION * VISION, "({x}, {y}) out of range");
    }
    // Open terrain at the corner reveals the complete quarter disc.
    for y in 0..=VISION {
        for x in 0..=VISION {
            if x * x + y * y <= VISION * VISION {
                let index = tile_index(x, y);
                assert!(
                    out.binary_search(&index).is_ok(),
                    "corner disc misses ({x}, {y})"
                );
            }
        }
    }

    // A radius larger than the map reveals every tile of an open map.
    collect_visible_tiles(
        Position::new(10, 10),
        MAP_W.max(MAP_H) + 100,
        &open,
        &mut out,
    );
    assert_eq!(out.len(), (MAP_W * MAP_H) as usize);

    // A negative radius is just the eye tile.
    collect_visible_tiles(Position::new(10, 10), -1, &open, &mut out);
    assert_eq!(out, vec![tile_index(10, 10)]);

    // A wall map keeps the sorted, unique contract.
    let walls = random_walls(4, 30);
    let opaque = |x: i32, y: i32| walls[tile_index(x, y)];
    collect_visible_tiles(Position::new(128, 128), VISION, &opaque, &mut out);
    for pair in out.windows(2) {
        assert!(pair[0] < pair[1], "wall output must be sorted and unique");
    }

    // Off-map eyes, including negatives just outside the map, see nothing.
    for eye in [
        Position::new(-1, -1),
        Position::new(-1, 5),
        Position::new(5, -1),
        Position::new(MAP_W, 5),
        Position::new(5, MAP_H),
        Position::new(i32::MIN, i32::MAX),
    ] {
        collect_visible_tiles(eye, VISION, &open, &mut out);
        assert!(out.is_empty(), "off-map eye ({}, {})", eye.x, eye.y);
    }
}

#[test]
fn fully_opaque_map_reveals_only_the_adjacent_ring() {
    let opaque = |_: i32, _: i32| true;
    let mut out = Vec::new();
    collect_visible_tiles(Position::new(128, 128), VISION, &opaque, &mut out);
    assert_eq!(out.len(), 9);
    for dy in -1..=1 {
        for dx in -1..=1 {
            assert!(
                out.contains(&tile_index(128 + dx, 128 + dy)),
                "({dx}, {dy})"
            );
        }
    }
}
