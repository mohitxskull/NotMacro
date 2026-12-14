//! Nearest-enemy selection and integer square root.

use notmacro_engine::prelude::Position;

use crate::world::scratch::SpatialEntry;
use crate::world::{StableId, Team};

pub(super) fn nearest_enemy(
    pos: Position,
    team: Team,
    grid: &[Vec<SpatialEntry>],
    nearby: &mut Vec<SpatialEntry>,
    range: i32,
) -> Option<StableId> {
    super::collect_nearby_unsorted(pos, grid, nearby);
    // Best candidate tracked inline: no extra allocation and no full sort.
    let mut best: Option<(i64, StableId)> = None;
    let limit = range as i64 * range as i64;
    for entry in nearby.iter() {
        if entry.team == team {
            continue;
        }
        let distance = pos.distance_squared(entry.pos);
        if distance > limit {
            continue;
        }
        let candidate = (distance, entry.stable);
        if best.is_none_or(|current| {
            candidate.0 < current.0 || (candidate.0 == current.0 && candidate.1 < current.1)
        }) {
            best = Some(candidate);
        }
    }
    best.map(|(_, stable)| stable)
}

/// Integer square root (floor) via Newton's method. No floating point.
pub(super) fn integer_sqrt(value: i64) -> i64 {
    if value <= 0 {
        return 0;
    }
    // Work in `u64`: `x + value / x` can exceed `i64::MAX` for inputs near
    // `i64::MAX` (reachable from crafted save data), which overflowed the old
    // `(x + 1) / 2` seed in debug builds. The result is at most `u32::MAX`.
    let value = value as u64;
    let mut x = value;
    let mut y = x / 2 + 1;
    while y < x {
        x = y;
        y = (x + value / x) / 2;
    }
    x as i64
}

#[cfg(test)]
mod tests {
    use super::integer_sqrt;

    #[test]
    fn integer_sqrt_handles_huge_inputs() {
        assert_eq!(integer_sqrt(0), 0);
        assert_eq!(integer_sqrt(1), 1);
        assert_eq!(integer_sqrt(99), 9);

        // Near `i64::MAX`: the old `(x + 1) / 2` seed overflowed here.
        let huge = i64::MAX;
        let root = integer_sqrt(huge);
        assert_eq!(root, 3_037_000_499);
        assert!((root as i128).pow(2) <= huge as i128);
        assert!((root as i128 + 1).pow(2) > huge as i128);
    }
}
