//! Symmetric shadowcasting with exact integer slopes.
//!
//! This follows Albert Ford's *Symmetric Shadowcasting*
//! (<https://www.albertford.com/shadowcasting/>): the recursive shadowcaster is
//! organised into four quadrants of rows, and a floor tile is revealed only
//! when its centre lies inside the sector still in view ([`is_symmetric`]).
//! Rounding the sector's column bounds with ties up on one side and ties down on
//! the other makes the result symmetric: for open tiles, A sees B exactly when
//! B sees A. Slopes stay exact rationals, so every comparison is integer
//! cross-multiplication and the result is deterministic.

use notmacro_engine::prelude::Position;

use super::super::map::{in_bounds, tile_index, MAP_H, MAP_W};

/// A rational slope `num / den` with `den > 0`.
#[derive(Clone, Copy)]
struct Slope {
    num: i64,
    den: i64,
}

impl Slope {
    /// The slope through the origin's left edge, `-1 / 1`.
    const NEG_ONE: Slope = Slope { num: -1, den: 1 };
    /// The slope through the origin's right edge, `1 / 1`.
    const ONE: Slope = Slope { num: 1, den: 1 };

    /// `num / den`, normalised to a positive denominator.
    fn new(num: i64, den: i64) -> Self {
        if den < 0 {
            Self {
                num: -num,
                den: -den,
            }
        } else {
            Self { num, den }
        }
    }

    /// `depth * self` rounded to the nearest integer, ties toward `+inf`.
    ///
    /// `floor(depth * num / den + 1/2)` with exact integer division.
    fn mul_round_up(self, depth: i64) -> i64 {
        let num = depth * self.num;
        (2 * num + self.den).div_euclid(2 * self.den)
    }

    /// `depth * self` rounded to the nearest integer, ties toward `-inf`.
    ///
    /// `ceil(depth * num / den - 1/2)`, i.e. the negation of the ties-up
    /// rounding of the negated slope.
    fn mul_round_down(self, depth: i64) -> i64 {
        let num = depth * self.num;
        -((self.den - 2 * num).div_euclid(2 * self.den))
    }
}

/// One row of a quadrant: `depth` tiles out, between two slopes.
#[derive(Clone, Copy)]
struct Row {
    depth: i32,
    start: Slope,
    end: Slope,
}

impl Row {
    /// The next row out, keeping the current sector.
    fn next(self) -> Self {
        Self {
            depth: self.depth + 1,
            ..self
        }
    }

    /// Inclusive column range whose inscribed diamonds overlap the sector.
    ///
    /// Computed once per row: the scan narrows `start` while iterating, but
    /// that must not change the range already being visited.
    fn columns(self) -> (i32, i32) {
        let depth = i64::from(self.depth);
        let min = self.start.mul_round_up(depth);
        let max = self.end.mul_round_down(depth);
        // |min|, |max| <= depth, and depth is bounded by the map size.
        (min as i32, max as i32)
    }
}

/// The four quadrant transforms `(ax, bx, ay, by)`.
///
/// A `(depth, col)` tile maps to the offset
/// `(col * ax + depth * bx, col * ay + depth * by)`. Together the quadrants
/// cover the plane; tiles on the diagonals are visited twice and deduplicated
/// by [`collect_visible_tiles`].
const QUADRANTS: [(i32, i32, i32, i32); 4] = [
    (1, 0, 0, -1), // north
    (0, 1, 1, 0),  // east
    (1, 0, 0, 1),  // south
    (0, -1, 1, 0), // west
];

/// The slope tangent to the left edge of `(depth, col)`.
fn tile_slope(depth: i32, col: i32) -> Slope {
    Slope::new(2 * i64::from(col) - 1, 2 * i64::from(depth))
}

/// Whether the centre of `(row.depth, col)` lies inside the row's sector.
///
/// This is the symmetry rule: a floor tile is revealed only when its centre is
/// in the sector, exactly the condition under which the tile also sees the
/// origin's centre.
fn is_symmetric(row: Row, col: i32) -> bool {
    let depth = i64::from(row.depth);
    let col = i64::from(col);
    col * row.start.den >= depth * row.start.num && col * row.end.den <= depth * row.end.num
}

/// Collects every in-bounds tile within `radius` of `eye` that is visible,
/// as dense tile indices sorted ascending and deduplicated.
///
/// `opaque(x, y)` reports whether an in-bounds tile blocks sight. The eye's own
/// tile is always visible (a unit standing in a thicket still sees its tile).
/// Out-of-bounds space is treated as opaque, so shadows stop at the map edge.
/// An eye outside the map sees nothing: there is no valid origin tile, and the
/// map is not a continuation of space (this is legal input, e.g. a corrupt
/// save).
pub(super) fn collect_visible_tiles(
    eye: Position,
    radius: i32,
    opaque: &impl Fn(i32, i32) -> bool,
    out: &mut Vec<usize>,
) {
    out.clear();
    if !in_bounds(eye.x, eye.y) {
        return;
    }
    out.push(tile_index(eye.x, eye.y));
    // Row depth is Chebyshev distance, so no in-bounds tile is farther than
    // the map's larger dimension. Out-of-bounds space is opaque, which stops
    // the scan at the edge anyway; the clamp only bounds the loop for absurd
    // radii.
    let max_depth = radius.min(MAP_W.max(MAP_H));
    if max_depth >= 1 {
        let radius_sq = i64::from(radius) * i64::from(radius);
        for quadrant in QUADRANTS {
            let row = Row {
                depth: 1,
                start: Slope::NEG_ONE,
                end: Slope::ONE,
            };
            cast_light(eye, row, max_depth, radius_sq, quadrant, opaque, out);
        }
    }
    out.sort_unstable();
    out.dedup();
}

/// Scans one row of a quadrant and recurses into the rows behind its walls.
///
/// The visit order is fixed: quadrants in [`QUADRANTS`] order, rows
/// depth-first as the recursion descends, columns left to right. A run of wall
/// tiles narrows the sector; when a floor follows a wall the sector's start
/// moves to the wall's tangent, and when a wall follows a floor the shadowed
/// rows behind it are scanned with the sector's end moved to the same tangent.
fn cast_light(
    eye: Position,
    row: Row,
    max_depth: i32,
    radius_sq: i64,
    quadrant: (i32, i32, i32, i32),
    opaque: &impl Fn(i32, i32) -> bool,
    out: &mut Vec<usize>,
) {
    let (ax, bx, ay, by) = quadrant;
    // Map offset in i64: the eye may sit near an i32 extreme in tests, and the
    // quadrant transform must not overflow before the map bounds reject it.
    let to_map = |depth: i32, col: i32| {
        (
            i64::from(eye.x) + i64::from(col) * i64::from(ax) + i64::from(depth) * i64::from(bx),
            i64::from(eye.y) + i64::from(col) * i64::from(ay) + i64::from(depth) * i64::from(by),
        )
    };
    let in_map = |x: i64, y: i64| x >= 0 && y >= 0 && x < i64::from(MAP_W) && y < i64::from(MAP_H);

    let mut row = row;
    let (min_col, max_col) = row.columns();
    let depth = row.depth;
    // The quadrant transform is a rotation/reflection, so a tile's squared
    // distance from the eye is simply `depth^2 + col^2`.
    let depth_sq = i64::from(depth) * i64::from(depth);
    // The tile to the left; the row's first column has none, which counts as
    // neither a wall nor a floor.
    let (mut prev_wall, mut prev_floor) = (false, false);
    for col in min_col..=max_col {
        let (x, y) = to_map(depth, col);
        let on_map = in_map(x, y);
        let wall = !on_map || opaque(x as i32, y as i32);
        if wall || is_symmetric(row, col) {
            let col_sq = i64::from(col) * i64::from(col);
            if on_map && depth_sq + col_sq <= radius_sq {
                out.push(tile_index(x as i32, y as i32));
            }
        }
        if prev_wall && !wall {
            row.start = tile_slope(depth, col);
        }
        if prev_floor && wall && depth < max_depth {
            let mut next = row.next();
            next.end = tile_slope(depth, col);
            cast_light(eye, next, max_depth, radius_sq, quadrant, opaque, out);
        }
        prev_wall = wall;
        prev_floor = !wall;
    }
    if prev_floor && depth < max_depth {
        cast_light(eye, row.next(), max_depth, radius_sq, quadrant, opaque, out);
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
