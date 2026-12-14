use super::super::*;

#[test]
fn scratch_capacity_is_reused_across_ticks() {
    let mut game = Game::new(0x5EED);
    for _ in 0..30 {
        game.tick();
    }
    let checksum = game.checksum();

    // Warm the broadphase, then capture every bucket's capacity.
    game.build_spatial_grid();
    let buckets: Vec<usize> = game.scratch.spatial.iter().map(Vec::capacity).collect();
    let entries = game.scratch.spatial_entries.capacity();
    let occupancy_ptr = game.scratch.occupancy.as_ptr();

    // Rebuilding repeatedly must reuse the same allocations.
    for _ in 0..8 {
        game.build_spatial_grid();
        game.build_occupancy();
    }

    let buckets_after: Vec<usize> = game.scratch.spatial.iter().map(Vec::capacity).collect();
    assert_eq!(buckets, buckets_after, "spatial buckets were reallocated");
    assert_eq!(
        entries,
        game.scratch.spatial_entries.capacity(),
        "spatial entry list was reallocated"
    );
    assert_eq!(
        occupancy_ptr,
        game.scratch.occupancy.as_ptr(),
        "occupancy buffer was reallocated"
    );

    // Scratch work never touches hashed state.
    assert_eq!(game.checksum(), checksum);
}
