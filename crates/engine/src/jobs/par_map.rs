//! Index-addressed parallel map and in-place work helpers.

use std::mem::MaybeUninit;
use std::sync::OnceLock;

use super::pool::JobPool;

/// Process-wide worker pool shared by the convenience helpers.
///
/// Creating a [`JobPool`] spawns one OS thread per worker, so doing it per call
/// made small maps (the per-tick state checksum is one) cost more in thread
/// creation than in actual work. The pool is created on first use, sized to the
/// machine's available parallelism, and lives for the rest of the process.
///
/// That lifetime is deliberate: a `OnceLock` has no teardown hook, the workers
/// are idle on a condvar between calls, and the OS reclaims the threads at
/// process exit. A caller that needs a bounded pool lifetime should own a
/// [`JobPool`] and use [`par_map_in`] / [`par_for_each_in`].
///
/// The shared pool's width decides chunking; a caller that needs a specific
/// chunk count should own a [`JobPool`] and use the `*_in` helpers.
fn shared_pool() -> &'static JobPool {
    static POOL: OnceLock<JobPool> = OnceLock::new();
    POOL.get_or_init(|| {
        let workers = std::thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(1);
        JobPool::new(workers)
    })
}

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

/// Items per job when splitting `len` items across `workers` lanes.
///
/// The `*_in` helpers derive `workers` from the pool width, so owning pools of
/// different widths exercises different chunk boundaries (and therefore
/// different job sizes and scheduling) while the index-addressed results stay
/// identical.
fn chunk_size(len: usize, workers: usize) -> usize {
    len.div_ceil(workers.max(1)).max(1)
}

/// Drops the `R` values already written into one chunk if its job unwinds.
///
/// `par_map_in` initialises slots in place and only converts the whole vector
/// with `assume_init` after the scope returned successfully. Without this guard
/// a panic in `f` would leak every value written so far (the `MaybeUninit`
/// vector is dropped without running their destructors).
struct InitGuard<'a, R> {
    slots: &'a mut [MaybeUninit<R>],
    written: usize,
}

impl<'a, R> InitGuard<'a, R> {
    fn new(slots: &'a mut [MaybeUninit<R>]) -> Self {
        Self { slots, written: 0 }
    }

    /// Keep the written values: they are owned by the final `assume_init`.
    fn disarm(&mut self) {
        self.written = 0;
    }
}

impl<R> Drop for InitGuard<'_, R> {
    fn drop(&mut self) {
        for index in (0..self.written).rev() {
            // SAFETY: `written` is incremented exactly once after each
            // successful `slot.write`, so `0..written` are initialised and are
            // dropped here exactly once (the outer vector is `MaybeUninit`).
            unsafe { self.slots[index].assume_init_drop() };
        }
    }
}

/// Maps `f` over `items` in parallel, storing each result at its input index.
///
/// The closure receives the item's index and a shared reference to the item.
/// Work runs on a lazily created, process-wide [`JobPool`] (sized to the
/// machine's available parallelism); `workers == 1` takes the sequential path.
/// Any larger value runs on the shared pool, whose width decides the chunking;
/// use [`par_map_in`] with a pool you own to control the chunk count.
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
    if workers <= 1 {
        return map_sequential(items, &f);
    }
    par_map_in(shared_pool(), items, f)
}

/// Like [`par_map_deterministic`], but reuses `pool` instead of the shared one.
///
/// The pool's worker count decides the chunking (clamped to the item count);
/// the result is still indexed by input position and independent of it.
pub fn par_map_in<T, R, F>(pool: &JobPool, items: &[T], f: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(usize, &T) -> R + Sync,
{
    par_map_chunked(pool, items, pool.workers(), f)
}

/// Shared implementation: chunk `items` into `workers` lanes on `pool`.
fn par_map_chunked<T, R, F>(pool: &JobPool, items: &[T], workers: usize, f: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(usize, &T) -> R + Sync,
{
    if items.is_empty() {
        return Vec::new();
    }
    let workers = workers.max(1).min(items.len());
    if workers <= 1 {
        return map_sequential(items, &f);
    }

    let chunk_size = chunk_size(items.len(), workers);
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
                let mut guard = InitGuard::new(chunk_out);
                // `chunk_items` and `chunk_out` come from `chunks`/`chunks_mut`
                // over the same length, so they have equal length per chunk.
                for (offset, item) in chunk_items.iter().enumerate() {
                    let value = f_ref(base + offset, item);
                    // Write first, then record: if `f` panics, `written` still
                    // counts only fully initialised slots.
                    guard.slots[offset].write(value);
                    guard.written += 1;
                }
                guard.disarm();
            });
        }
    });

    // SAFETY: the chunks partition `0..items.len()` exactly once, and the scope
    // returned only after every slot was written. If a worker panicked, the
    // scope propagated that panic instead of reaching this point, and each
    // chunk's `InitGuard` already dropped the values it had written.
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
    if workers <= 1 {
        for (index, item) in items.iter_mut().enumerate() {
            f(index, item);
        }
        return;
    }
    par_for_each_in(shared_pool(), items, f);
}

/// Like [`par_for_each_deterministic`], but reuses `pool`.
pub fn par_for_each_in<T, F>(pool: &JobPool, items: &mut [T], f: F)
where
    T: Send,
    F: Fn(usize, &mut T) + Sync,
{
    par_for_each_chunked(pool, items, pool.workers(), f)
}

/// Shared implementation: chunk `items` into `workers` lanes on `pool`.
fn par_for_each_chunked<T, F>(pool: &JobPool, items: &mut [T], workers: usize, f: F)
where
    T: Send,
    F: Fn(usize, &mut T) + Sync,
{
    if items.is_empty() {
        return;
    }
    let workers = workers.max(1).min(items.len());
    if workers <= 1 {
        for (index, item) in items.iter_mut().enumerate() {
            f(index, item);
        }
        return;
    }

    let chunk_size = chunk_size(items.len(), workers);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_pool_is_created_once() {
        // Same instance on every call: no per-call thread spawning.
        assert!(std::ptr::eq(shared_pool(), shared_pool()));
    }

    #[test]
    fn requested_workers_change_the_chunking() {
        // The worker count must be observable in the chunk boundaries again,
        // otherwise "identical for every worker count" tests prove nothing.
        assert_eq!(chunk_size(100, 1), 100);
        assert_eq!(chunk_size(100, 4), 25);
        assert_eq!(chunk_size(100, 8), 13);
        assert_eq!(chunk_size(100, 16), 7);
        assert_ne!(chunk_size(100, 4), chunk_size(100, 8));
        // Uneven splits still cover every item exactly once.
        let size = chunk_size(257, 5);
        assert_eq!(size, 52);
        assert!(size * 4 < 257 && size * 5 >= 257);
    }

    #[test]
    fn repeated_maps_match_the_sequential_result() {
        let items: Vec<u64> = (0..4096).collect();
        let expected: Vec<u64> = items
            .iter()
            .enumerate()
            .map(|(index, value)| index as u64 * 31 + value)
            .collect();
        // The first call creates the pool; later calls must reuse it and still
        // produce the exact index-addressed result.
        for workers in [2, 4, 8] {
            assert_eq!(
                par_map_deterministic(&items, workers, |index, value| index as u64 * 31 + value),
                expected
            );
        }
    }
}
