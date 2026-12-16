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
#[test]
fn incremental_update_matches_a_full_rebuild() {
    fn collected(index: &SpatialIndex<u32>) -> Vec<(u32, u32)> {
        let mut out: Vec<(u32, u32)> = index
            .occupied()
            .iter()
            .flat_map(|&cell| index.cell(cell as usize).map(move |&value| (cell, value)))
            .collect();
        out.sort_unstable();
        out
    }

    let mut state: Vec<(u32, (i32, i32), u32)> = (0..200u32)
        .map(|key| (key, ((key * 7 % 64) as i32, (key * 11 % 48) as i32), key))
        .collect();
    let mut incremental = SpatialIndex::new(grid());
    incremental.begin_update();
    for &(key, position, value) in &state {
        incremental.upsert(key, position, value);
    }
    incremental.end_update();

    let mut noise = 0x1234_5678_9ABC_DEF0u64;
    let mut next = move || {
        noise ^= noise << 13;
        noise ^= noise >> 7;
        noise ^= noise << 17;
        noise
    };
    for round in 0..6u32 {
        // Arbitrary moves, removals and new keys, then re-submit the survivors.
        for entry in &mut state {
            if next() % 3 == 0 {
                entry.1 = ((next() % 64) as i32, (next() % 48) as i32);
            }
        }
        state.retain(|_| next() % 7 != 0);
        for offset in 0..5 {
            let key = 1_000 + round * 5 + offset;
            state.push((key, ((next() % 64) as i32, (next() % 48) as i32), key));
        }

        let capacity = incremental.capacity();
        incremental.begin_update();
        for &(key, position, value) in &state {
            incremental.upsert(key, position, value);
        }
        incremental.end_update();
        assert_eq!(incremental.capacity(), capacity, "update reallocated");
    }

    let mut full = SpatialIndex::new(grid());
    for &(_, position, value) in &state {
        full.insert(position, value);
    }
    full.finish();

    assert_eq!(incremental.len(), full.len());
    assert_eq!(incremental.len(), state.len());
    assert_eq!(collected(&incremental), collected(&full));
}

#[test]
fn incremental_keys_survive_compaction_and_reuse() {
    fn collected(index: &SpatialIndex<u32>) -> Vec<(u32, u32)> {
        let mut out: Vec<(u32, u32)> = index
            .occupied()
            .iter()
            .flat_map(|&cell| index.cell(cell as usize).map(move |&value| (cell, value)))
            .collect();
        out.sort_unstable();
        out
    }
    fn submit(index: &mut SpatialIndex<u32>, state: &[(u32, (i32, i32), u32)]) {
        index.begin_update();
        for &(key, position, value) in state {
            index.upsert(key, position, value);
        }
        index.end_update();
    }

    let mut state: Vec<(u32, (i32, i32), u32)> = (0..40u32)
        .map(|key| (key, ((key % 8) as i32, (key % 6) as i32), key))
        .collect();
    let mut index = SpatialIndex::new(grid());
    submit(&mut index, &state);

    // Compaction between brackets must remap every stored key.
    index.finish_compact();

    // Move everything and drop every fourth key.
    state.retain(|(key, _, _)| key % 4 != 0);
    for entry in &mut state {
        entry.1 = (((entry.0 * 5) % 64) as i32, ((entry.0 * 3) % 48) as i32);
    }
    submit(&mut index, &state);

    // Reuse a dropped key with a new value.
    state.push((4, (10, 10), 444));
    submit(&mut index, &state);

    let mut full = SpatialIndex::new(grid());
    for &(_, position, value) in &state {
        full.insert(position, value);
    }
    full.finish();
    assert_eq!(index.len(), state.len());
    assert_eq!(collected(&index), collected(&full));
}

#[test]
fn handle_api_mixing_inside_update_is_consistent() {
    fn collected(index: &SpatialIndex<u32>) -> Vec<(u32, u32)> {
        let mut out: Vec<(u32, u32)> = index
            .occupied()
            .iter()
            .flat_map(|&cell| index.cell(cell as usize).map(move |&value| (cell, value)))
            .collect();
        out.sort_unstable();
        out
    }

    let mut index = SpatialIndex::new(grid());
    index.begin_update();
    index.upsert(1, (0, 0), 10);
    index.end_update();

    // Mix the handle API into an open bracket: both the re-submitted key and
    // the handle-inserted entry must survive, the removed one must not.
    index.begin_update();
    index.upsert(1, (0, 0), 10);
    let kept = index.insert((7, 7), 77);
    let removed = index.insert((9, 9), 88);
    assert_eq!(index.remove(removed), Some(88));
    index.end_update();
    assert!(index.get(kept).is_some());

    let mut full = SpatialIndex::new(grid());
    full.insert((0, 0), 10);
    full.insert((7, 7), 77);
    full.finish();
    assert_eq!(index.len(), 2);
    assert_eq!(collected(&index), collected(&full));
}

#[test]
fn finish_compact_on_an_emptied_index_matches_finish_then_compact() {
    fn emptied() -> SpatialIndex<u32> {
        let mut index = SpatialIndex::new(grid());
        let handles: Vec<_> = (0..8u32)
            .map(|step| index.insert(((step % 4) as i32, (step % 3) as i32), step))
            .collect();
        for handle in handles {
            index.remove(handle);
        }
        index
    }
    fn refilled(index: &mut SpatialIndex<u32>) -> Vec<u32> {
        for step in 0..5 {
            index.insert((2, 2), step);
        }
        index.finish();
        index.cell(grid().cell_index(2, 2)).copied().collect()
    }

    let mut separate = emptied();
    separate.finish();
    separate.compact();
    let mut fused = emptied();
    fused.finish_compact();
    assert!(fused.is_compacted());
    // The empty path must clear the free list and rotate the spare allocation
    // like compact() does, or later inserts reuse slots in another order.
    assert_eq!(refilled(&mut separate), refilled(&mut fused));
    assert_eq!(separate.len(), fused.len());
}

#[test]
fn upsert_keeps_live_and_dirty_consistent_inside_a_bracket() {
    fn collected(index: &SpatialIndex<u32>) -> Vec<(u32, u32)> {
        let mut out: Vec<(u32, u32)> = index
            .occupied()
            .iter()
            .flat_map(|&cell| index.cell(cell as usize).map(move |&value| (cell, value)))
            .collect();
        out.sort_unstable();
        out
    }

    let mut index = SpatialIndex::new(grid());
    index.begin_update();
    index.upsert(1, (0, 0), 10);
    index.upsert(2, (8, 8), 20);
    assert_eq!(index.len(), 2);
    // finish() inside the bracket must see the correct live total.
    index.finish();
    let old_cell = grid().cell_index(8, 8);
    let new_cell = grid().cell_index(16, 16);
    assert_eq!(index.cell(old_cell).copied().collect::<Vec<_>>(), [20]);
    // Moving an existing key must mark the grouping dirty by itself: the next
    // finish() has to rebuild the order (a no-op would keep the stale cell).
    index.upsert(2, (16, 16), 21);
    index.finish();
    assert!(
        index.cell(old_cell).next().is_none(),
        "the old cell must be empty after the move"
    );
    assert_eq!(index.cell(new_cell).copied().collect::<Vec<_>>(), [21]);
    // A new key must also keep the live total right.
    index.upsert(3, (24, 24), 30);
    assert_eq!(index.len(), 3);
    index.finish();
    assert_eq!(index.end_update(), 3);

    let mut full = SpatialIndex::new(grid());
    full.insert((0, 0), 10);
    full.insert((16, 16), 21);
    full.insert((24, 24), 30);
    full.finish();
    assert_eq!(collected(&index), collected(&full));
}
