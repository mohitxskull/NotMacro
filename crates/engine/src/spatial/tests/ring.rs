//! Chebyshev ring traversal coverage.

use super::grid;

use crate::spatial::Grid;

#[test]
fn thin_huge_grid_rings_skip_everything_outside() {
    let grid = Grid::new(i32::MAX, 1, 1).expect("thin max grid");
    let mut visited = Vec::new();

    // No ring can reach i32::MAX cells from (0, 0) on a one-row grid.
    grid.for_each_cell_in_ring(0, 0, i32::MAX, |cell| visited.push(cell));
    assert!(visited.is_empty(), "absurd ring visited {visited:?}");

    // A mid ring only visits its in-grid cell, exactly once.
    grid.for_each_cell_in_ring(0, 0, 5, |cell| visited.push(cell));
    assert_eq!(visited, [grid.cell_offset(5, 0)]);

    // An out-of-grid centre: ring 101 is reachable, but only (1, 0) is in.
    visited.clear();
    grid.for_each_cell_in_ring(-100, 0, 101, |cell| visited.push(cell));
    assert_eq!(visited, [grid.cell_offset(1, 0)]);
}

#[test]
fn small_grid_ring_visits_every_intersecting_cell_once() {
    let grid = grid();
    let (cx, cy, ring) = (3, 2, 4);
    let mut visited = Vec::new();
    grid.for_each_cell_in_ring(cx, cy, ring, |cell| visited.push(cell));
    visited.sort_unstable();
    let mut unique = visited.clone();
    unique.dedup();
    assert_eq!(unique.len(), visited.len(), "ring visited a cell twice");

    let mut expected: Vec<usize> = Vec::new();
    for y in 0..grid.cells_h() {
        for x in 0..grid.cells_w() {
            if (x - cx).abs().max((y - cy).abs()) == ring {
                expected.push(grid.cell_offset(x, y));
            }
        }
    }
    expected.sort_unstable();
    assert_eq!(visited, expected);
}

#[test]
fn ring_guard_boundaries_are_exact() {
    let grid = grid(); // 32 x 24 cells
    let chebyshev_ring = |cx: i32, cy: i32, ring: i32| {
        let mut expected: Vec<usize> = Vec::new();
        for y in 0..grid.cells_h() {
            for x in 0..grid.cells_w() {
                if (x - cx).abs().max((y - cy).abs()) == ring {
                    expected.push(grid.cell_offset(x, y));
                }
            }
        }
        expected.sort_unstable();
        expected
    };
    for (cx, cy, ring) in [
        (-5, -5, 0),  // ring 0 around an out-of-grid centre: nothing
        (-2, 0, 1),   // one ring short of the grid: nothing
        (-2, 0, 2),   // exactly the gap: first column
        (0, 0, 0),    // corner centre, ring 0
        (0, 0, 31),   // exactly the farthest corner
        (0, 0, 32),   // one past it: nothing
        (31, 23, 31), // far corner centre, opposite corner
        (40, 40, 16), // far outside, one short of the gap
        (40, 40, 17), // exactly the gap
    ] {
        let mut visited = Vec::new();
        grid.for_each_cell_in_ring(cx, cy, ring, |cell| visited.push(cell));
        visited.sort_unstable();
        assert_eq!(
            visited,
            chebyshev_ring(cx, cy, ring),
            "ring {ring} around ({cx}, {cy})"
        );
    }
}
