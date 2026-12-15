//! Layer/texture bucketing and the batch list.
//!
//! The batcher is allocation-free in steady state and uses no hash maps:
//!
//! 1. Distinct layers are kept in a small **sorted key list** (linear scan,
//!    insertion only when a new layer appears).
//! 2. A stable **counting sort** by layer places instances into contiguous
//!    per-layer buckets in submission order.
//! 3. Each bucket is ordered by texture with a stable **LSD radix sort** on the
//!    64-bit texture key (8 passes of 8-bit counting sort).
//!
//! The result is deterministic: layers ascending, textures ascending within a
//! layer, and equal keys keep submission order.
//!
//! # Painter's order
//!
//! A `layer` is the only ordering key *across different textures*. Inside one
//! layer instances are grouped by texture, so a sprite submitted later can be
//! drawn under an earlier one when the two use different textures. Overlapping
//! transparent content must therefore occupy distinct layers; the game does
//! this by giving each contiguous depth run its own layer. Equal-texture
//! submissions keep their order exactly.

use crate::resources::Texture2D;

use super::instance::{ArraySlice, Instance};

/// Copyable, non-owning description of a texture-array slice used by a batch.
///
/// Unlike [`ArraySlice`] it does not own the [`TextureArray`] handle: it only
/// records the raw GL name and layer while the owning instance is alive.
///
/// [`TextureArray`]: crate::renderer::TextureArray
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ArrayBinding {
    /// Raw `GL_TEXTURE_2D_ARRAY` name.
    pub(crate) texture: glow::Texture,
    /// Layer to sample inside the array.
    pub(crate) layer: u32,
}

impl ArrayBinding {
    fn of(slice: &ArraySlice) -> Self {
        Self {
            texture: slice.texture.raw(),
            layer: slice.layer,
        }
    }
}

/// One contiguous run of instances sharing a layer and texture, i.e. one
/// instanced draw call produced by the last [`Renderer::flush`].
///
/// [`Renderer::flush`]: crate::renderer::Renderer::flush
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Batch {
    /// Layer/Z key shared by every instance in the run.
    pub(crate) layer: i32,
    /// Texture bound for the run. Default for texture-array runs.
    pub(crate) texture: Texture2D,
    /// Index of the first instance in the flush order.
    pub(crate) start: usize,
    /// Number of instances in the run.
    pub(crate) count: usize,
    /// When set, this run samples a layer of a texture array instead.
    pub(crate) array: Option<ArrayBinding>,
}

/// Reusable layer/texture bucketing state.
///
/// All buffers are retained between frames so steady-state batching performs no
/// allocations and no hashing.
pub(crate) struct Batcher {
    /// Distinct layer values, kept sorted ascending.
    layer_keys: Vec<i32>,
    /// Per-layer instance count (parallel to `layer_keys`).
    layer_counts: Vec<usize>,
    /// Start offset of each sorted layer bucket in `order`.
    layer_start: Vec<usize>,
    /// Next free slot of each bucket while filling `order`.
    layer_cursor: Vec<usize>,
    /// Instance indices in final draw order.
    order: Vec<u32>,
    /// Radix-sort ping-pong buffer, same length as `order`.
    scratch: Vec<u32>,
    /// 8-bit radix bucket counters.
    counts: [usize; 256],
    /// Texture runs of the last [`Batcher::rebuild`].
    batches: Vec<Batch>,
}

impl Default for Batcher {
    fn default() -> Self {
        Self {
            layer_keys: Vec::new(),
            layer_counts: Vec::new(),
            layer_start: Vec::new(),
            layer_cursor: Vec::new(),
            order: Vec::new(),
            scratch: Vec::new(),
            // Arrays above 32 elements do not implement `Default`.
            counts: [0; 256],
            batches: Vec::new(),
        }
    }
}

impl Batcher {
    /// Bucket index of `layer` in the sorted key list.
    ///
    /// `layer` is a general Z/y-sort key, so a y-sorted scene can have hundreds
    /// of distinct layers; a binary search keeps this per-instance lookup
    /// logarithmic instead of quadratic in the layer count.
    #[inline]
    fn bucket_of(keys: &[i32], layer: i32) -> usize {
        keys.binary_search(&layer)
            .expect("layer was collected above")
    }

    /// Recompute the draw order and batch list for `instances`.
    pub(super) fn rebuild(&mut self, instances: &[Instance]) {
        // Pass 1: collect the distinct layers into a sorted key list. The set
        // of layers is tiny (a handful of small ints), so a linear scan beats
        // both a hash map and binary search and keeps the table dense for the
        // counting sort.
        self.layer_keys.clear();
        for inst in instances {
            match self.layer_keys.iter().position(|&key| key >= inst.layer) {
                Some(position) if self.layer_keys[position] == inst.layer => {}
                Some(position) => self.layer_keys.insert(position, inst.layer),
                None => self.layer_keys.push(inst.layer),
            }
        }

        let layer_count = self.layer_keys.len();
        self.layer_counts.clear();
        self.layer_counts.resize(layer_count, 0);
        for inst in instances {
            self.layer_counts[Self::bucket_of(&self.layer_keys, inst.layer)] += 1;
        }

        // Per-layer bucket offsets.
        self.layer_start.clear();
        self.layer_cursor.clear();
        let mut running = 0;
        for &count in &self.layer_counts {
            self.layer_start.push(running);
            self.layer_cursor.push(running);
            running += count;
        }

        // Pass 2: stable counting sort by layer. Submission order is preserved
        // inside each layer.
        self.order.clear();
        self.order.resize(instances.len(), 0);
        for (index, inst) in instances.iter().enumerate() {
            let bucket = Self::bucket_of(&self.layer_keys, inst.layer);
            let slot = self.layer_cursor[bucket];
            self.order[slot] = index as u32;
            self.layer_cursor[bucket] += 1;
        }

        // Pass 3: stable radix sort by texture key inside every layer bucket.
        self.scratch.clear();
        self.scratch.resize(instances.len(), 0);
        for position in 0..layer_count {
            let start = self.layer_start[position];
            let count = self.layer_counts[position];
            if count > 1 {
                Self::radix_sort_texture(
                    instances,
                    &mut self.order[start..start + count],
                    &mut self.scratch[start..start + count],
                    &mut self.counts,
                );
            }
        }

        // Collapse into contiguous (layer, texture) runs for the draw loop.
        self.batches.clear();
        let mut start = 0;
        while start < self.order.len() {
            let first = &instances[self.order[start] as usize];
            let mut end = start + 1;
            while end < self.order.len() {
                let next = &instances[self.order[end] as usize];
                if next.layer != first.layer || !next.same_texture(first) {
                    break;
                }
                end += 1;
            }
            self.batches.push(Batch {
                layer: first.layer,
                texture: first.texture,
                start,
                count: end - start,
                array: first.array.as_ref().map(ArrayBinding::of),
            });
            start = end;
        }
    }

    /// Stable LSD radix sort of `slice` by 64-bit texture key.
    ///
    /// Eight passes of 8-bit counting sort; an even number of passes means the
    /// final order lands back in `slice` after the ping-pong with `scratch`.
    fn radix_sort_texture(
        instances: &[Instance],
        slice: &mut [u32],
        scratch: &mut [u32],
        counts: &mut [usize; 256],
    ) {
        let mut src: &mut [u32] = slice;
        let mut dst: &mut [u32] = scratch;

        for shift in (0..64).step_by(8) {
            counts.fill(0);
            for &index in src.iter() {
                let digit = ((instances[index as usize].texture_key >> shift) & 0xff) as usize;
                counts[digit] += 1;
            }

            let mut sum = 0;
            for count in counts.iter_mut() {
                let n = *count;
                *count = sum;
                sum += n;
            }

            for &index in src.iter() {
                let digit = ((instances[index as usize].texture_key >> shift) & 0xff) as usize;
                dst[counts[digit]] = index;
                counts[digit] += 1;
            }

            std::mem::swap(&mut src, &mut dst);
        }
    }

    /// Instance indices in final draw order.
    pub(super) fn order(&self) -> &[u32] {
        &self.order
    }

    /// Batches produced by the last [`Batcher::rebuild`].
    pub(super) fn batches(&self) -> &[Batch] {
        &self.batches
    }

    /// Drop the produced order and batches while keeping allocated capacity.
    pub(crate) fn clear(&mut self) {
        self.order.clear();
        self.batches.clear();
    }
}

/// Benchmark entry point: rebuilds the batcher for synthetic
/// `(layer, texture)` keys and returns the number of ordered instances.
///
/// Only compiled with the `bench` feature, so the batching internals stay
/// private to the crate while `benches/` can still measure the build/sort path.
#[cfg(feature = "bench")]
pub fn bench_rebuild(keys: &[(i32, u64)]) -> usize {
    let instances: Vec<Instance> = keys
        .iter()
        .map(|&(layer, texture_key)| Instance::synthetic(layer, texture_key))
        .collect();
    let mut batcher = Batcher::default();
    batcher.rebuild(&instances);
    batcher.order().len()
}
