use super::{Batcher, Instance};

fn instance(layer: i32, texture_key: u64) -> Instance {
    Instance::for_test(layer, texture_key)
}

fn batch_summary(batcher: &Batcher) -> Vec<(i32, usize, usize)> {
    batcher
        .batches()
        .iter()
        .map(|batch| (batch.layer, batch.start, batch.count))
        .collect()
}

#[test]
fn bucket_sort_preserves_layer_order() {
    // Submitted out of layer order; layers must come out ascending while
    // keeping submission order inside each layer.
    let instances = [
        instance(10, 1),
        instance(-5, 1),
        instance(10, 1),
        instance(0, 1),
        instance(-5, 1),
    ];
    let mut batcher = Batcher::default();
    batcher.rebuild(&instances);

    assert_eq!(batcher.order(), &[1, 4, 3, 0, 2]);
    assert_eq!(
        batch_summary(&batcher),
        vec![(-5, 0, 2), (0, 2, 1), (10, 3, 2)]
    );
}

#[test]
fn bucket_sort_is_stable_for_equal_keys() {
    // One layer, repeated texture keys: equal keys keep submission order and
    // the texture runs themselves are ordered by key.
    let instances = [
        instance(5, 7),
        instance(5, 3),
        instance(5, 7),
        instance(5, 3),
        instance(5, 5),
    ];
    let mut batcher = Batcher::default();
    batcher.rebuild(&instances);

    assert_eq!(batcher.order(), &[1, 3, 4, 0, 2]);
    assert_eq!(
        batch_summary(&batcher),
        vec![(5, 0, 2), (5, 2, 1), (5, 3, 2)]
    );
}

#[test]
fn radix_sort_orders_full_64_bit_keys() {
    // Keys that differ only in high bytes must still sort numerically; a
    // single-pass or 32-bit sort would get these wrong.
    let instances = [
        instance(3, 0x0000_0001_0000_0002),
        instance(3, 0x0000_0000_ffff_ffff),
        instance(3, 0x8000_0000_0000_0000),
        instance(3, 0x0000_0001_0000_0001),
    ];
    let mut batcher = Batcher::default();
    batcher.rebuild(&instances);

    assert_eq!(batcher.order(), &[1, 3, 0, 2]);
}

#[test]
fn bucket_sort_splits_equal_texture_across_layers() {
    // Same texture in two layers still yields one batch per layer.
    let instances = [
        instance(1, 9),
        instance(0, 9),
        instance(1, 9),
        instance(0, 9),
    ];
    let mut batcher = Batcher::default();
    batcher.rebuild(&instances);

    assert_eq!(batcher.order(), &[1, 3, 0, 2]);
    assert_eq!(batch_summary(&batcher), vec![(0, 0, 2), (1, 2, 2)]);
}
