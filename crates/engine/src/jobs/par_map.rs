//! Index-addressed parallel map and in-place work helpers.

use std::mem::MaybeUninit;

use super::pool::JobPool;

fn map_sequential<T, R, F>(items: &[T], f: &F) -> Vec<R>
where
    F: Fn(usize, &T) -> R,
{
    items
        .iter()
        .enumerate()
        .map(|(index, item)| f(index, item))
        .collect()
}

/// Maps `f` over `items` in parallel, storing each result at its input index.
///
/// The closure receives the item's index and a shared reference to the item.
/// A temporary [`JobPool`] with `workers` threads (clamped to the item count)
/// is created for the call; use [`par_map_in`] to reuse an existing pool.
///
/// # Determinism
///
/// Results are written to `out[index]`, never appended in completion order, so
/// the returned vector is exactly `items.iter().enumerate().map(f).collect()`
/// for any number of workers and any scheduling.
///
/// # Panics
///
/// Panics if `f` panics (the panic is propagated after every job finished).
pub fn par_map_deterministic<T, R, F>(items: &[T], workers: usize, f: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(usize, &T) -> R + Sync,
{
    if items.is_empty() {
        return Vec::new();
    }
    let workers = workers.max(1).min(items.len());
    if workers == 1 {
        return map_sequential(items, &f);
    }
    let pool = JobPool::new(workers);
    par_map_in(&pool, items, f)
}

/// Like [`par_map_deterministic`], but reuses `pool` instead of spawning one.
///
/// The pool's worker count decides the chunking (clamped to the item count);
/// the result is still indexed by input position and independent of it.
pub fn par_map_in<T, R, F>(pool: &JobPool, items: &[T], f: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(usize, &T) -> R + Sync,
{
    if items.is_empty() {
        return Vec::new();
    }
    let workers = pool.workers().min(items.len());
    if workers <= 1 {
        return map_sequential(items, &f);
    }

    let chunk_size = items.len().div_ceil(workers);
    // Write results straight into their final index-addressed slots. Compared
    // to `Vec<Option<R>>` this removes the per-item discriminant write/read and
    // the `expect` unwrap pass; the only remaining allocation is the returned
    // vector itself.
    let mut out: Vec<MaybeUninit<R>> = Vec::with_capacity(items.len());
    out.resize_with(items.len(), MaybeUninit::uninit);

    pool.scope(|scope| {
        let f_ref = &f;
        for (chunk_index, (chunk_items, chunk_out)) in items
            .chunks(chunk_size)
            .zip(out.chunks_mut(chunk_size))
            .enumerate()
        {
            let base = chunk_index * chunk_size;
            scope.spawn(move || {
                for (offset, (item, slot)) in
                    chunk_items.iter().zip(chunk_out.iter_mut()).enumerate()
                {
                    slot.write(f_ref(base + offset, item));
                }
            });
        }
    });

    // SAFETY: the chunks partition `0..items.len()` exactly once, and the scope
    // returned only after every slot was written. If a worker panicked, the
    // scope propagated that panic instead of reaching this point (already
    // written values are then leaked by `MaybeUninit`, never dropped twice).
    unsafe { out.into_iter().map(|slot| slot.assume_init()).collect() }
}

/// Applies `f` to every item in parallel, in place.
///
/// Each item is handed to exactly one job together with its global index, and
/// the chunks are disjoint mutable slices, so no item is touched twice.
///
/// # Determinism
///
/// This is only deterministic when `f`'s effect on `items[index]` depends on
/// `(index, current value)` alone — i.e. it writes to its own index-addressed
/// slot and does not touch shared state. Under that rule the final slice is
/// identical to a sequential `for (i, item) in items.iter_mut().enumerate()`.
///
/// # Panics
///
/// Panics if `f` panics (the panic is propagated after every job finished).
pub fn par_for_each_deterministic<T, F>(items: &mut [T], workers: usize, f: F)
where
    T: Send,
    F: Fn(usize, &mut T) + Sync,
{
    if items.is_empty() {
        return;
    }
    let workers = workers.max(1).min(items.len());
    if workers == 1 {
        for (index, item) in items.iter_mut().enumerate() {
            f(index, item);
        }
        return;
    }
    let pool = JobPool::new(workers);
    par_for_each_in(&pool, items, f);
}

/// Like [`par_for_each_deterministic`], but reuses `pool`.
pub fn par_for_each_in<T, F>(pool: &JobPool, items: &mut [T], f: F)
where
    T: Send,
    F: Fn(usize, &mut T) + Sync,
{
    if items.is_empty() {
        return;
    }
    let workers = pool.workers().min(items.len());
    if workers <= 1 {
        for (index, item) in items.iter_mut().enumerate() {
            f(index, item);
        }
        return;
    }

    let chunk_size = items.len().div_ceil(workers);
    pool.scope(|scope| {
        let f_ref = &f;
        for (chunk_index, chunk) in items.chunks_mut(chunk_size).enumerate() {
            let base = chunk_index * chunk_size;
            scope.spawn(move || {
                for (offset, item) in chunk.iter_mut().enumerate() {
                    f_ref(base + offset, item);
                }
            });
        }
    });
}
