use super::{extend_f32_bytes, Batcher, Instance};

fn instance(layer: i32, texture_key: u64) -> Instance {
    Instance::synthetic(layer, texture_key)
}

fn batch_summary(batcher: &Batcher) -> Vec<(i32, usize, usize)> {
    batcher
        .batches()
        .iter()
        .map(|batch| (batch.layer, batch.start, batch.count))
        .collect()
}

#[test]
fn f32_bytes_are_native_endian_and_round_trip() {
    let values = [0.0f32, 1.0, -2.5, f32::from_bits(0x7fc0_0001)];
    let mut bytes = Vec::new();
    extend_f32_bytes(&mut bytes, &values);

    // Same 4-byte-per-value layout the GPU upload expects.
    assert_eq!(bytes.len(), values.len() * std::mem::size_of::<f32>());
    // MSRV is 1.89: `as_chunks` is available, but `chunks_exact` keeps the
    // 4-byte split explicit.
    let chunks = bytes.chunks_exact(4);
    assert!(chunks.remainder().is_empty());
    for (chunk, value) in chunks.zip(values) {
        let word = u32::from_ne_bytes(chunk.try_into().expect("chunks_exact yields 4 bytes"));
        assert_eq!(f32::from_bits(word).to_bits(), value.to_bits());
    }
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
fn many_layers_stay_sorted_and_stable() {
    // `layer` is a general y-sort key, so a scene can have hundreds of
    // distinct layers submitted out of order.
    let mut instances = Vec::new();
    for i in 0..500u32 {
        let layer = (500 - i) as i32;
        instances.push(instance(layer, u64::from(i % 7)));
        instances.push(instance(layer, u64::from(i % 7)));
    }
    let mut batcher = Batcher::default();
    batcher.rebuild(&instances);

    let mut expected: Vec<u32> = (0..instances.len() as u32).collect();
    expected.sort_by_key(|&index| {
        let inst = &instances[index as usize];
        (inst.layer, inst.texture_key)
    });
    assert_eq!(batcher.order(), expected.as_slice());
}

#[test]
fn layers_are_the_only_cross_texture_order_key() {
    // Same layer, two textures submitted in "wrong" order: the texture sort,
    // not submission order, decides the draw order. This pins the documented
    // contract that overlapping content must use distinct layers.
    let instances = [instance(0, 9), instance(0, 2)];
    let mut batcher = Batcher::default();
    batcher.rebuild(&instances);
    assert_eq!(batcher.order(), &[1, 0]);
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

#[test]
fn bucket_sort_matches_stable_reference_order() {
    // Dense mixed layers and repeated texture keys: the batcher must produce
    // exactly the stable sort by (layer, texture key) that the docs promise.
    let mut instances = Vec::new();
    for i in 0..200 {
        let layer = [100, -3, 0, 7, 7, 42][i % 6];
        let texture = (i % 11) as u64 * 3;
        instances.push(instance(layer, texture));
    }

    let mut expected: Vec<u32> = (0..instances.len() as u32).collect();
    expected.sort_by_key(|&index| {
        let inst = &instances[index as usize];
        (inst.layer, inst.texture_key)
    });

    let mut batcher = Batcher::default();
    batcher.rebuild(&instances);
    assert_eq!(batcher.order(), expected.as_slice());

    // Batches must be the maximal runs of equal (layer, texture) in that order.
    let mut expected_batches = Vec::new();
    let mut start = 0;
    while start < expected.len() {
        let first = &instances[expected[start] as usize];
        let mut end = start + 1;
        while end < expected.len() {
            let next = &instances[expected[end] as usize];
            if next.layer != first.layer || next.texture_key != first.texture_key {
                break;
            }
            end += 1;
        }
        expected_batches.push((first.layer, start, end - start));
        start = end;
    }
    assert_eq!(batch_summary(&batcher), expected_batches);
}

#[test]
fn repeated_rebuild_is_identical_and_empty_input_clears() {
    let instances = [
        instance(3, 5),
        instance(1, 2),
        instance(3, 1),
        instance(2, 2),
    ];
    let mut batcher = Batcher::default();
    batcher.rebuild(&instances);
    let order = batcher.order().to_vec();
    let batches = batch_summary(&batcher);

    batcher.rebuild(&instances);
    assert_eq!(batcher.order(), order.as_slice());
    assert_eq!(batch_summary(&batcher), batches);

    batcher.rebuild(&[]);
    assert!(batcher.order().is_empty());
    assert!(batcher.batches().is_empty());
}
