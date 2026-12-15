//! Compaction and contiguous-query coverage.

use super::grid;
use crate::spatial::SpatialIndex;

#[test]
fn compaction_preserves_every_cell_and_its_order() {
    let mut index = SpatialIndex::new(grid());
    for step in 0..300 {
        index.insert((step % 64, (step * 7) % 48), step);
    }
    index.finish();

    let cells = index.occupied().to_vec();
    let before: Vec<Vec<i32>> = cells
        .iter()
        .map(|&cell| index.cell(cell as usize).copied().collect())
        .collect();

    index.compact();
    assert!(index.is_compacted());
    let after: Vec<Vec<i32>> = cells
        .iter()
        .map(|&cell| index.cell(cell as usize).copied().collect())
        .collect();
    let contiguous: Vec<Vec<i32>> = cells
        .iter()
        .map(|&cell| index.cell_contiguous(cell as usize).copied().collect())
        .collect();
    assert_eq!(
        before, after,
        "the default query is unchanged by compaction"
    );
    assert_eq!(
        before, contiguous,
        "the contiguous query returns the same entries in the same order"
    );
}

#[test]
fn cell_contiguous_without_compaction_falls_back_to_cell_order() {
    let mut index = SpatialIndex::new(grid());
    index.insert((0, 0), 'a');
    index.insert((0, 0), 'b');
    index.finish();
    assert!(!index.is_compacted());
    assert_eq!(
        index.cell_contiguous(0).copied().collect::<Vec<_>>(),
        index.cell(0).copied().collect::<Vec<_>>()
    );
}

#[test]
fn compaction_never_aliases_a_handle_to_another_entry() {
    let mut index = SpatialIndex::new(grid());
    let handles: Vec<_> = (0..50)
        .map(|step| index.insert((step % 8, step % 6), step))
        .collect();
    index.finish();
    index.compact();

    for (step, &handle) in handles.iter().enumerate() {
        // A handle may still point at its own entry (if the entry happened not
        // to move), but it must never resolve to a different one.
        assert!(
            index.get(handle).is_none() || index.get(handle) == Some(&(step as i32)),
            "handle {step} was aliased"
        );
    }
}

#[test]
fn repeated_compaction_reuses_capacity_and_is_deterministic() {
    fn build(index: &mut SpatialIndex<u32>) {
        index.clear();
        for step in 0..200u32 {
            index.insert((((step * 3) % 64) as i32, ((step * 5) % 48) as i32), step);
        }
        index.finish();
        index.compact();
    }

    let mut index = SpatialIndex::new(grid());
    build(&mut index);
    let capacity = index.capacity();
    let first: Vec<u32> = index
        .occupied()
        .iter()
        .flat_map(|&cell| index.cell_contiguous(cell as usize).copied())
        .collect();
    build(&mut index);
    assert_eq!(index.capacity(), capacity, "compaction reallocated");
    let second: Vec<u32> = index
        .occupied()
        .iter()
        .flat_map(|&cell| index.cell_contiguous(cell as usize).copied())
        .collect();
    assert_eq!(first, second, "same operations, same compacted order");
}

#[test]
fn fused_finish_compact_matches_finish_then_compact() {
    fn build() -> SpatialIndex<u32> {
        let mut index = SpatialIndex::new(grid());
        for step in 0..250u32 {
            index.insert((((step * 7) % 64) as i32, ((step * 11) % 48) as i32), step);
        }
        // Churn so slots are recycled and the layout is not insertion order.
        let handles: Vec<_> = (0..20).map(|_| index.insert((3, 3), 999)).collect();
        for handle in handles.into_iter().step_by(2) {
            index.remove(handle);
        }
        index
    }

    let mut separate = build();
    separate.finish();
    separate.compact();

    let mut fused = build();
    fused.finish_compact();
    assert!(fused.is_compacted());

    assert_eq!(fused.occupied(), separate.occupied());
    for &cell in separate.occupied() {
        let expected: Vec<u32> = separate.cell_contiguous(cell as usize).copied().collect();
        let actual: Vec<u32> = fused.cell_contiguous(cell as usize).copied().collect();
        assert_eq!(actual, expected, "cell {cell}");
        assert_eq!(
            fused.cell(cell as usize).copied().collect::<Vec<_>>(),
            expected,
            "default query agrees too"
        );
    }
}

#[test]
fn fused_compaction_reuses_capacity_across_rebuilds() {
    let mut index = SpatialIndex::new(grid());
    let cycle = |index: &mut SpatialIndex<u32>| {
        index.clear();
        for step in 0..300u32 {
            index.insert(((step % 64) as i32, ((step * 5) % 48) as i32), step);
        }
        index.finish_compact();
    };
    cycle(&mut index);
    let capacity = index.capacity();
    for _ in 0..4 {
        cycle(&mut index);
        assert_eq!(index.capacity(), capacity, "fused compaction reallocated");
    }
}
