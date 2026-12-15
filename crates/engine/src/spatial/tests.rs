//! Geometry and index behaviour driven through the public `spatial` surface.

use super::{CellRect, Grid, SpatialIndex};

fn grid() -> Grid {
    Grid::new(64, 48, 2)
}

#[test]
fn cell_mapping_is_row_major_and_clamped() {
    let grid = grid();
    assert_eq!((grid.cells_w(), grid.cells_h()), (32, 24));
    assert_eq!(grid.cell_count(), 32 * 24);
    assert_eq!(grid.cell_index(0, 0), 0);
    assert_eq!(grid.cell_index(2, 0), 1);
    assert_eq!(grid.cell_index(0, 2), 32);
    // Out-of-range world positions clamp instead of panicking.
    assert_eq!(grid.cell_index(-5, -5), 0);
    assert_eq!(grid.cell_index(1000, 1000), grid.cell_count() - 1);
    // Index and coordinates round-trip.
    for cell in [0usize, 1, 31, 32, 700, grid.cell_count() - 1] {
        let (cx, cy) = grid.cell_xy(cell);
        assert_eq!(grid.cell_offset(cx, cy), cell);
    }
}

#[test]
fn ring_cells_are_the_chebyshev_square() {
    let grid = grid();
    let mut cells = Vec::new();
    grid.for_each_cell_in_ring(10, 10, 0, |cell| cells.push(cell));
    assert_eq!(cells, [grid.cell_offset(10, 10)]);

    cells.clear();
    grid.for_each_cell_in_ring(10, 10, 2, |cell| cells.push(cell));
    assert_eq!(cells.len(), 16);
    for cell in cells {
        let (x, y) = grid.cell_xy(cell);
        assert_eq!((x - 10).abs().max((y - 10).abs()), 2);
    }
}

#[test]
fn cell_distance_is_zero_inside_and_exact_outside() {
    let grid = grid();
    // Cell (1, 1) spans world 2..=3 on both axes.
    assert_eq!(grid.cell_distance_sq((2, 2), 1, 1), 0);
    assert_eq!(grid.cell_distance_sq((2, 0), 1, 1), 4);
    assert_eq!(grid.cell_distance_sq((0, 0), 1, 1), 8);

    // Fixed point: 1/16 units. Cell (1, 1) starts at world 2 = 32 fixed units.
    assert_eq!(grid.cell_distance_fixed_sq(2 * 16, 2 * 16, 1, 1), 0);
    assert_eq!(grid.cell_distance_fixed_sq(2 * 16, 0, 1, 1), 32 * 32);
}

#[test]
fn rect_bounds_are_normalised_and_clamped() {
    let rect = CellRect::new(5, 6, 2, 3);
    assert_eq!((rect.min_x(), rect.min_y()), (2, 3));
    assert_eq!((rect.max_x(), rect.max_y()), (5, 6));
    assert_eq!((rect.width(), rect.height()), (4, 4));
    assert_eq!(rect.area(), 16);
    assert!(rect.contains(2, 3));
    assert!(!rect.contains(1, 3));

    let clamped = CellRect::new(-10, -10, 1000, 1000).clamped(&grid());
    assert_eq!(
        (
            clamped.min_x(),
            clamped.min_y(),
            clamped.max_x(),
            clamped.max_y()
        ),
        (0, 0, 31, 23)
    );
}

#[test]
fn insert_group_and_query_a_cell() {
    let mut index = SpatialIndex::new(grid());
    index.insert((0, 0), "a");
    index.insert((1, 1), "b");
    index.insert((4, 4), "c");
    index.finish();

    assert_eq!(index.len(), 3);
    // Cell size 2: (4, 4) is cell (2, 2), row-major offset 2 * 32 + 2.
    let far = grid().cell_index(4, 4);
    assert_eq!(index.occupied(), [0, far as u32]);
    assert_eq!(index.cell(0).copied().collect::<Vec<_>>(), ["a", "b"]);
    assert_eq!(index.cell(far).copied().collect::<Vec<_>>(), ["c"]);
    assert_eq!(index.cell(1).count(), 0);
}

#[test]
fn update_moves_between_cells_and_is_reflected_after_finish() {
    let mut index = SpatialIndex::new(grid());
    let handle = index.insert((0, 0), 7);
    index.finish();
    assert!(index.update(handle, (10, 10)));
    index.finish();

    assert_eq!(index.cell(0).count(), 0);
    assert_eq!(
        index
            .cell(grid().cell_index(10, 10))
            .copied()
            .collect::<Vec<_>>(),
        [7]
    );
    assert_eq!(index.get(handle), Some(&7));
}

#[test]
fn removed_and_cleared_handles_are_stale() {
    let mut index = SpatialIndex::new(grid());
    let handle = index.insert((0, 0), 1);
    assert_eq!(index.remove(handle), Some(1));
    assert_eq!(index.remove(handle), None);
    assert_eq!(index.get(handle), None);
    assert!(!index.update(handle, (2, 2)));

    // The slot is recycled, but the old handle still cannot address it.
    let reused = index.insert((2, 2), 2);
    assert_eq!(index.get(reused), Some(&2));
    assert_eq!(index.get(handle), None);

    index.clear();
    assert_eq!(index.get(reused), None);
    index.finish();
    assert!(index.is_empty());
    assert_eq!(index.occupied().len(), 0);
}

#[test]
fn capacity_is_retained_across_rebuilds() {
    let mut index = SpatialIndex::new(grid());
    for y in 0..20 {
        for x in 0..20 {
            index.insert((x, y), x + y);
        }
    }
    index.finish();
    let capacity = index.capacity();
    let occupied = index.occupied().len();

    index.clear();
    for y in 0..20 {
        for x in 0..20 {
            index.insert((x, y), x + y);
        }
    }
    index.finish();
    assert_eq!(index.capacity(), capacity, "slot storage was reallocated");
    assert_eq!(index.occupied().len(), occupied);
}

#[test]
fn rect_query_visits_exactly_the_entries_in_the_rectangle() {
    let mut index = SpatialIndex::new(grid());
    let mut expected = Vec::new();
    for y in 0..24 {
        for x in 0..32 {
            index.insert((x * 2, y * 2), (x, y));
            if (5..=10).contains(&x) && (7..=9).contains(&y) {
                expected.push((x, y));
            }
        }
    }
    index.finish();

    let mut found = Vec::new();
    index.for_each_in_rect(CellRect::new(5, 7, 10, 9), |value| found.push(*value));
    found.sort_unstable();
    expected.sort_unstable();
    assert_eq!(found, expected);
}

#[test]
fn circle_query_finds_everything_within_radius() {
    let mut index = SpatialIndex::new(grid());
    let center = (32, 24);
    let radius = 9;
    let mut expected = Vec::new();
    for y in 0..24 {
        for x in 0..32 {
            let pos = (x * 2, y * 2);
            let dx = pos.0 - center.0;
            let dy = pos.1 - center.1;
            index.insert(pos, (x, y));
            if dx * dx + dy * dy <= radius * radius {
                expected.push((x, y));
            }
        }
    }
    index.finish();

    let mut found = Vec::new();
    index.neighbors(center, radius, |value| found.push(*value));
    for value in expected {
        assert!(found.contains(&value), "missed {value:?}");
    }
    // The broadphase is conservative but must not reach cells entirely
    // outside the circle.
    for &(x, y) in &found {
        let dx = (x * 2) - center.0;
        let dy = (y * 2) - center.1;
        assert!(
            dx * dx + dy * dy <= (radius + 2) * (radius + 2),
            "far entry {x},{y} was yielded"
        );
    }
}

#[test]
fn iteration_is_deterministic_for_the_same_operations() {
    fn run() -> Vec<(i32, i32)> {
        let mut index = SpatialIndex::new(grid());
        for step in 0..500 {
            let x = (step * 7) % 64;
            let y = (step * 11) % 48;
            index.insert((x, y), (x, y));
        }
        index.finish();
        let mut out = Vec::new();
        index.for_each_in_circle((32, 24), 20, |value| out.push(*value));
        out
    }
    assert_eq!(run(), run());
}
