//! Incremental update bracket coverage.

use crate::spatial::SpatialIndex;

use super::grid;

#[test]
#[cfg(debug_assertions)]
#[should_panic(expected = "no incremental update in progress")]
fn end_update_after_clear_is_rejected_in_debug() {
    let mut index = SpatialIndex::new(grid());
    index.begin_update();
    index.upsert(1, (0, 0), 10);
    index.clear();
    index.end_update();
}

#[test]
fn clear_ends_the_bracket_and_a_new_one_works() {
    let mut index = SpatialIndex::new(grid());
    index.begin_update();
    index.upsert(1, (0, 0), 10);
    index.clear();
    // The bracket is gone; start a fresh one and submit the survivors.
    index.begin_update();
    index.upsert(2, (4, 4), 20);
    assert_eq!(index.end_update(), 1);
    assert_eq!(
        index
            .cell(grid().cell_index(4, 4))
            .copied()
            .collect::<Vec<_>>(),
        [20]
    );
}
