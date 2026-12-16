//! Regression tests for [`StampedTable`](super::StampedTable).

use std::collections::BTreeMap;

use super::*;

/// Deterministic xorshift, so the differential tests are reproducible.
fn next(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

/// `count` distinct keys whose home slot is `home` at capacity `mask + 1`.
fn keys_with_home(home: usize, mask: usize, count: usize) -> Vec<u64> {
    (0u64..)
        .filter(|&key| slot_index(key, mask) == home)
        .take(count)
        .collect()
}

#[test]
fn generations_invalidate_previous_entries() {
    let mut table: StampedTable<i32> = StampedTable::new();
    table.begin();
    table.insert(3, 30);
    assert_eq!(table.get(3), Some(30));
    assert_eq!(table.get(2), None);

    table.begin();
    assert_eq!(table.get(3), None, "old generation is invalid");
    table.insert(2, 20);
    assert_eq!(table.get(2), Some(20));
    assert_eq!(table.get(3), None);
}

#[test]
fn colliding_keys_are_all_reachable() {
    // Two keys with the same home slot (capacity 8) exercise the probe.
    let mut table: StampedTable<i32> = StampedTable::new();
    table.begin();
    table.insert(1, 10);
    let mask = table.capacity() - 1;
    let collision = keys_with_home(slot_index(1, mask), mask, 2)
        .into_iter()
        .find(|&key| key != 1)
        .expect("a distinct colliding key");
    table.insert(collision, 20);
    assert_eq!(table.get(1), Some(10));
    assert_eq!(table.get(collision), Some(20));
    assert_eq!(table.get(999), None);
}

#[test]
fn stale_slots_do_not_hide_new_generation_keys() {
    let mut table: StampedTable<i32> = StampedTable::new();
    table.begin();
    table.insert(0, 0); // establishes capacity 8
    let mask = table.capacity() - 1;
    // Fill the front of the table in generation 1.
    for home in 0..2 {
        let key = keys_with_home(home, mask, 1)[0];
        table.insert(key, -1);
    }

    // New generation: every slot is logically free, including the front of
    // the stale cluster. Inserts must reuse those slots and never jump past
    // one, because `get` stops at the first slot free this generation.
    table.begin();
    let mut keys = Vec::new();
    keys.extend(keys_with_home(0, mask, 2));
    for home in 1..4 {
        keys.extend(keys_with_home(home, mask, 1));
    }
    for (offset, &key) in keys.iter().enumerate() {
        table.insert(key, 100 + offset as i32);
    }
    assert_eq!(table.capacity(), 8, "the test stays in one capacity");
    for (offset, &key) in keys.iter().enumerate() {
        assert_eq!(
            table.get(key),
            Some(100 + offset as i32),
            "key {key} must stay reachable"
        );
    }
}

#[test]
fn matches_a_reference_map_across_generations() {
    let mut table: StampedTable<u64> = StampedTable::new();
    let mut reference = BTreeMap::new();
    let mut state = 0x0BAD_5EED_1234_5678u64;
    for round in 0..16u64 {
        table.begin();
        reference.clear();
        for _ in 0..(round * 13 % 64) {
            let key = next(&mut state) % 128;
            let value = next(&mut state);
            table.insert(key, value);
            reference.insert(key, value);
        }
        for key in 0..128 {
            assert_eq!(
                table.get(key),
                reference.get(&key).copied(),
                "round {round} key {key}"
            );
        }
    }
}

#[test]
fn growing_mid_generation_keeps_every_key() {
    let mut table: StampedTable<u64> = StampedTable::new();
    table.begin();
    for key in 0..100 {
        table.insert(key, key * 3);
    }
    assert!(table.capacity() > 8, "the table grew");
    for key in 0..100 {
        assert_eq!(table.get(key), Some(key * 3), "key {key}");
    }
}

#[test]
fn epoch_wrap_clears_stale_slots() {
    let mut table: StampedTable<i32> = StampedTable::new();
    table.begin();
    table.insert(1, 10);
    table.epoch = u32::MAX;
    table.insert(2, 20);
    assert_eq!(table.get(2), Some(20));

    table.begin(); // wraps to 0: clear once, resume at 1
    assert_eq!(table.epoch, 1);
    assert_eq!(table.get(1), None);
    assert_eq!(table.get(2), None);

    table.insert(3, 30);
    assert_eq!(table.get(3), Some(30));
    table.begin();
    assert_eq!(table.get(3), None, "the wrapped generation still clears");
    table.insert(4, 40);
    assert_eq!(table.get(4), Some(40));
}

#[test]
fn insert_before_any_begin_starts_a_generation() {
    let mut table: StampedTable<i32> = StampedTable::new();
    table.insert(5, 50);
    assert_ne!(table.epoch, 0);
    assert_eq!(table.get(5), Some(50));
    table.insert(5, 51);
    assert_eq!(table.get(5), Some(51));
}

#[test]
fn absent_lookup_stops_on_a_stale_slot() {
    let mut table: StampedTable<i32> = StampedTable::new();
    table.begin();
    table.insert(0, 0); // generation 1, makes capacity 8
    let mask = table.capacity() - 1;
    let pair = keys_with_home(0, mask, 2);

    table.begin();
    table.insert(pair[1], 7); // generation 2, home 0
    assert_eq!(table.get(pair[1]), Some(7));
    // `pair[0]` is absent but shares home 0: the probe must stop at the first
    // stale slot after the live entry instead of running forever.
    assert_eq!(table.get(pair[0]), None);
    table.insert(pair[0], 8);
    assert_eq!(table.get(pair[0]), Some(8));
}

#[test]
fn overwriting_does_not_grow() {
    let mut table: StampedTable<i32> = StampedTable::new();
    table.begin();
    for key in 0..5 {
        table.insert(key, key as i32);
    }
    // 5 live entries in 8 slots: one more *new* key would grow.
    let capacity = table.capacity();
    table.insert(0, 100);
    assert_eq!(table.capacity(), capacity, "overwrite kept capacity");
    assert_eq!(table.get(0), Some(100));
    assert_eq!(table.live, 5, "overwrite kept one live entry per key");
}

#[test]
fn capacity_follows_the_live_set_not_the_key_range() {
    let mut table: StampedTable<i32> = StampedTable::new();
    table.begin();
    table.insert(u64::MAX, 1);
    let huge_key_slots = table.capacity();
    assert!(huge_key_slots <= 8, "a huge key must not size the table");
    for key in 0..100 {
        table.insert(key, key as i32);
    }
    assert!(table.capacity() < 512, "capacity tracks the live count");
    for key in 0..100 {
        assert_eq!(table.get(key), Some(key as i32));
    }
    assert_eq!(table.get(u64::MAX), Some(1));
}

#[test]
fn capacity_is_retained_across_generations() {
    let mut table: StampedTable<i32> = StampedTable::new();
    table.begin();
    for key in 0..64 {
        table.insert(key, key as i32);
    }
    let capacity = table.capacity();
    table.begin();
    table.insert(0, 0);
    assert_eq!(table.capacity(), capacity);
    assert_eq!(table.get(0), Some(0));
    assert_eq!(table.get(1), None);
}
