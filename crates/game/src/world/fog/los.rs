//! Recursive shadowcasting with exact integer slopes.

use notmacro_engine::prelude::Position;

use super::super::map::{in_bounds, tile_index};

/// A rational slope `num / den` with `den > 0`.
///
/// Shadowcasting compares the slopes of the cast ray boundaries, so exact
/// integer cross-multiplication replaces floating point.
type Slope = (i64, i64);

/// A slope with a positive denominator.
fn slope(num: i64, den: i64) -> Slope {
    if den < 0 {
        (-num, -den)
    } else {
        (num, den)
    }
}

/// Orders two slopes exactly.
fn cmp_slope(a: Slope, b: Slope) -> std::cmp::Ordering {
    (a.0 * b.1).cmp(&(b.0 * a.1))
}

/// The eight octant transforms: `(xx, xy, yx, yy)`.
///
/// For a point `(dx, dy)` in the current octant the map offset is
/// `(dx * xx + dy * xy, dx * yx + dy * yy)`.
const OCTANTS: [(i32, i32, i32, i32); 8] = [
    (1, 0, 0, 1),
    (0, 1, 1, 0),
    (0, -1, 1, 0),
    (-1, 0, 0, 1),
    (-1, 0, 0, -1),
    (0, -1, -1, 0),
    (0, 1, -1, 0),
    (1, 0, 0, -1),
];

/// Collects every in-bounds tile within `radius` of `eye` that is visible,
/// as dense tile indices sorted ascending and deduplicated.
///
/// `opaque(x, y)` reports whether an in-bounds tile blocks sight. The eye's own
/// tile is always visible (a unit standing in a thicket still sees its tile).
/// Out-of-bounds space is treated as opaque, so shadows stop at the map edge.
pub(super) fn collect_visible_tiles(
    eye: Position,
    radius: i32,
    opaque: &impl Fn(i32, i32) -> bool,
    out: &mut Vec<usize>,
) {
    out.clear();
    if in_bounds(eye.x, eye.y) {
        out.push(tile_index(eye.x, eye.y));
    }
    for (xx, xy, yx, yy) in OCTANTS {
        cast_light(
            eye,
            1,
            (1, 1),
            (0, 1),
            radius,
            (xx, xy, yx, yy),
            opaque,
            out,
        );
    }
    out.sort_unstable();
    out.dedup();
}

/// Recursive shadowcasting for one octant.
///
/// `row` is the current distance ring, `start`/`end` are the angular bounds
/// (as slopes) still in shadow, and `(xx, xy, yx, yy)` maps octant-local
/// coordinates to the map. Cells are visited in a fixed order; a run of opaque
/// cells narrows the interval and recurses for the rows behind it.
#[allow(clippy::too_many_arguments)]
fn cast_light(
    eye: Position,
    row: i32,
    start: Slope,
    end: Slope,
    radius: i32,
    octant: (i32, i32, i32, i32),
    opaque: &impl Fn(i32, i32) -> bool,
    out: &mut Vec<usize>,
) {
    use std::cmp::Ordering;

    let (xx, xy, yx, yy) = octant;
    if cmp_slope(start, end) != Ordering::Greater {
        return;
    }
    let mut start = start;
    let mut new_start = start;

    for j in row..=radius {
        let dy = -j;
        let mut dx = -j - 1;
        let mut blocked = false;
        while dx <= 0 {
            dx += 1;
            let x = eye.x + dx * xx + dy * xy;
            let y = eye.y + dx * yx + dy * yy;
            let left = slope(2 * dx as i64 - 1, 2 * dy as i64 + 1);
            let right = slope(2 * dx as i64 + 1, 2 * dy as i64 - 1);

            if cmp_slope(start, right) == Ordering::Less {
                continue;
            }
            if cmp_slope(end, left) == Ordering::Greater {
                break;
            }

            let in_map = in_bounds(x, y);
            let here_opaque = !in_map || opaque(x, y);
            if in_map && dx * dx + dy * dy <= radius * radius {
                out.push(tile_index(x, y));
            }

            if blocked {
                if here_opaque {
                    new_start = right;
                    continue;
                }
                blocked = false;
                start = new_start;
            }

            if here_opaque && j < radius {
                blocked = true;
                cast_light(eye, j + 1, start, left, radius, octant, opaque, out);
                new_start = right;
            }
        }
        if blocked {
            break;
        }
    }
}

/// The line-of-sight occluder predicate for one fog pass.
pub(super) fn occluder<'a>(
    tiles: &'a [u8],
    buildings: &'a [(i32, i32)],
) -> impl Fn(i32, i32) -> bool + 'a {
    move |x, y| {
        if !in_bounds(x, y) {
            return false;
        }
        super::super::map::tile_occludes(tiles[tile_index(x, y)])
            || buildings.binary_search(&(x, y)).is_ok()
    }
}
