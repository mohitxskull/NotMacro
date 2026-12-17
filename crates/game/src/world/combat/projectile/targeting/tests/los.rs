//! Exact-rational line-of-sight oracle and corner-tie pin.

use super::super::*;

/// Exact rational bound `num / den` with `den > 0`.
#[derive(Clone, Copy, Debug)]
struct Bound {
    num: i128,
    den: i128,
}

impl Bound {
    fn new(num: i128, den: i128) -> Self {
        if den < 0 {
            Self {
                num: -num,
                den: -den,
            }
        } else {
            Self { num, den }
        }
    }

    fn cmp(self, other: Self) -> std::cmp::Ordering {
        (self.num * other.den).cmp(&(other.num * self.den))
    }
}

/// Parameter interval `t` where `2 * (start + t * (end - start))` lies in the
/// open span `(2 * cell - 1, 2 * cell + 1)`: the segment is inside the open
/// square centred on `cell` on this axis.
fn axis_interval(start: i32, end: i32, cell: i32) -> Option<(Bound, Bound)> {
    let delta = 2 * (end as i128 - start as i128);
    let lo_value = 2 * cell as i128 - 1 - 2 * start as i128;
    let hi_value = 2 * cell as i128 + 1 - 2 * start as i128;
    if delta == 0 {
        return (lo_value < 0 && 0 < hi_value).then_some((Bound::new(0, 1), Bound::new(1, 1)));
    }
    let lo = Bound::new(lo_value, delta);
    let hi = Bound::new(hi_value, delta);
    Some(if lo.cmp(hi).is_lt() {
        (lo, hi)
    } else {
        (hi, lo)
    })
}

/// Whether the open segment crosses the interior of the cell centred on
/// `(cx, cy)`.
///
/// A half-open slab test with exact rational arithmetic: the segment crosses
/// the cell's interior iff the parameter intervals where it is inside the
/// cell's x span and y span overlap in the open interval `(0, 1)`. Touching a
/// corner leaves no overlap, which is exactly the documented tie rule.
fn crosses_cell_interior(from: Position, to: Position, cx: i32, cy: i32) -> bool {
    let (Some((x_lo, x_hi)), Some((y_lo, y_hi))) = (
        axis_interval(from.x, to.x, cx),
        axis_interval(from.y, to.y, cy),
    ) else {
        return false;
    };
    let zero = Bound::new(0, 1);
    let one = Bound::new(1, 1);
    let lo = [x_lo, y_lo, zero]
        .into_iter()
        .max_by(|a, b| a.cmp(*b))
        .expect("non-empty");
    let hi = [x_hi, y_hi, one]
        .into_iter()
        .min_by(|a, b| a.cmp(*b))
        .expect("non-empty");
    lo.cmp(hi).is_lt()
}

/// Independent reference for [`line_of_sight`]: enumerate every cell whose
/// open interior the segment crosses and check it against `blocked`. The two
/// endpoint cells are excluded, exactly like the traversal.
fn oracle_line_of_sight(from: Position, to: Position, blocked: &impl Fn(i32, i32) -> bool) -> bool {
    let (min_x, max_x) = (from.x.min(to.x), from.x.max(to.x));
    let (min_y, max_y) = (from.y.min(to.y), from.y.max(to.y));
    for cy in min_y..=max_y {
        for cx in min_x..=max_x {
            let cell = Position::new(cx, cy);
            if cell == from || cell == to {
                continue;
            }
            if crosses_cell_interior(from, to, cx, cy) && blocked(cx, cy) {
                return false;
            }
        }
    }
    true
}

#[test]
fn line_of_sight_matches_the_exact_rational_oracle() {
    let mut state = 0x0BAD_5EED_1234_5678u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for case in 0..400 {
        let from = Position::new((next() % 17) as i32 - 8, (next() % 17) as i32 - 8);
        let to = Position::new((next() % 17) as i32 - 8, (next() % 17) as i32 - 8);
        let mut walls = std::collections::BTreeSet::new();
        for _ in 0..8 {
            walls.insert(((next() % 17) as i32 - 8, (next() % 17) as i32 - 8));
        }
        let blocked = |x: i32, y: i32| walls.contains(&(x, y));
        assert_eq!(
            line_of_sight(from, to, &blocked),
            oracle_line_of_sight(from, to, &blocked),
            "case {case}: {from:?} -> {to:?} walls {walls:?}"
        );
    }
}

#[test]
fn line_of_sight_pins_the_corner_tie_rule() {
    // (0,0) -> (2,2) passes exactly through the corner shared by (1,0) and
    // (0,1): it touches those cells only at the corner, so they do not block.
    let corner_side = |x: i32, y: i32| (x, y) == (1, 0) || (x, y) == (0, 1);
    assert!(line_of_sight(
        Position::new(0, 0),
        Position::new(2, 2),
        &corner_side
    ));
    // The diagonal cell the segment actually travels through does block.
    let diagonal = |x: i32, y: i32| (x, y) == (1, 1);
    assert!(!line_of_sight(
        Position::new(0, 0),
        Position::new(2, 2),
        &diagonal
    ));
}
