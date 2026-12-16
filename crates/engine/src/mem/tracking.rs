//! Allocation accounting and per-scope attribution.
//!
//! [`TrackingAllocator`] wraps any [`GlobalAlloc`], keeps atomic lifetime
//! counters, and attributes each allocation to the innermost open
//! [`AllocScope`] on the current thread. Attribution is **exclusive**: bytes
//! allocated inside a nested scope belong to the nested scope, not its parent.
//!
//! Only a test binary or an example installs the wrapper:
//!
//! ```
//! use std::alloc::System;
//! use notmacro_engine::mem::TrackingAllocator;
//!
//! #[global_allocator]
//! static ALLOCATOR: TrackingAllocator<System> = TrackingAllocator::new(System);
//! ```

use std::alloc::{GlobalAlloc, Layout};
use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Maximum nesting depth tracked per thread; deeper scopes count toward the enclosing frame.
const MAX_SCOPE_DEPTH: usize = 64;

/// Wraps a global allocator and records allocation statistics.
#[derive(Debug)]
pub struct TrackingAllocator<A> {
    inner: A,
}

impl<A> TrackingAllocator<A> {
    /// Wrap `inner`.
    pub const fn new(inner: A) -> Self {
        Self { inner }
    }
}

/// A point-in-time snapshot of the process-wide counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AllocCounters {
    /// Successful allocation calls (including reallocations).
    pub allocations: usize,
    /// Deallocation calls.
    pub deallocations: usize,
    /// Total bytes ever requested from allocations.
    pub bytes_allocated: usize,
    /// Bytes currently live.
    pub live_bytes: usize,
    /// Highest value `live_bytes` has reached.
    pub peak_bytes: usize,
}

/// Per-scope totals for one thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScopeReport {
    /// Scope name.
    pub name: &'static str,
    /// Allocation calls attributed to this scope (exclusive).
    pub allocations: usize,
    /// Bytes attributed to this scope (exclusive).
    pub bytes: usize,
}

/// A full report: process counters plus this thread's scope totals.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AllocReport {
    /// Process-wide counters.
    pub counters: AllocCounters,
    /// Scope totals sorted by bytes descending, then name.
    pub scopes: Vec<ScopeReport>,
}

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static DEALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static BYTES_ALLOCATED: AtomicUsize = AtomicUsize::new(0);
static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
static PEAK_BYTES: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, Debug)]
struct Frame {
    name: &'static str,
    allocations: usize,
    bytes: usize,
}

/// Maximum distinct scope names aggregated per thread.
///
/// The per-thread state is a fixed array, never a `Vec`: a global allocator
/// must not use a thread-local with a destructor, because initialising it
/// allocates (the runtime aborts with "the global allocator may not use TLS with destructors").
const MAX_SCOPE_NAMES: usize = 32;

#[derive(Clone, Copy, Debug)]
struct Total {
    name: &'static str,
    allocations: usize,
    bytes: usize,
}

struct ThreadState {
    frames: [Frame; MAX_SCOPE_DEPTH],
    depth: usize,
    totals: [Total; MAX_SCOPE_NAMES],
    total_count: usize,
}

impl ThreadState {
    const fn new() -> Self {
        Self {
            frames: [Frame {
                name: "",
                allocations: 0,
                bytes: 0,
            }; MAX_SCOPE_DEPTH],
            depth: 0,
            totals: [Total {
                name: "",
                allocations: 0,
                bytes: 0,
            }; MAX_SCOPE_NAMES],
            total_count: 0,
        }
    }

    fn record_alloc(&mut self, bytes: usize) {
        if self.depth > 0 {
            let frame = &mut self.frames[self.depth - 1];
            frame.allocations = frame.allocations.saturating_add(1);
            frame.bytes = frame.bytes.saturating_add(bytes);
        }
    }

    fn push(&mut self, name: &'static str) -> usize {
        let depth = self.depth;
        if depth < MAX_SCOPE_DEPTH {
            self.frames[depth] = Frame {
                name,
                allocations: 0,
                bytes: 0,
            };
            self.depth += 1;
        }
        depth
    }

    fn pop(&mut self, depth: usize) -> Option<Frame> {
        if self.depth == depth + 1 {
            self.depth = depth;
            Some(self.frames[depth])
        } else {
            None
        }
    }

    fn add_total(&mut self, frame: Frame) {
        for total in &mut self.totals[..self.total_count] {
            if total.name == frame.name {
                total.allocations = total.allocations.saturating_add(frame.allocations);
                total.bytes = total.bytes.saturating_add(frame.bytes);
                return;
            }
        }
        if self.total_count < MAX_SCOPE_NAMES {
            self.totals[self.total_count] = Total {
                name: frame.name,
                allocations: frame.allocations,
                bytes: frame.bytes,
            };
            self.total_count += 1;
        }
    }
}

thread_local! {
    static STATE: RefCell<ThreadState> = const { RefCell::new(ThreadState::new()) };
}

/// Run `f` on this thread's state, or do nothing during reentrancy / teardown.
fn with_state<R>(f: impl FnOnce(&mut ThreadState) -> R) -> Option<R> {
    STATE
        .try_with(|cell| cell.try_borrow_mut().ok().map(|mut state| f(&mut state)))
        .ok()
        .flatten()
}

fn bump_peak(live: usize) {
    let mut peak = PEAK_BYTES.load(Ordering::Relaxed);
    while live > peak {
        match PEAK_BYTES.compare_exchange_weak(peak, live, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break,
            Err(actual) => peak = actual,
        }
    }
}

fn record_alloc(bytes: usize) {
    ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
    BYTES_ALLOCATED.fetch_add(bytes, Ordering::Relaxed);
    let live = LIVE_BYTES.fetch_add(bytes, Ordering::Relaxed) + bytes;
    bump_peak(live);
    with_state(|state| state.record_alloc(bytes));
}

fn record_dealloc(bytes: usize) {
    DEALLOCATIONS.fetch_add(1, Ordering::Relaxed);
    LIVE_BYTES.fetch_sub(bytes, Ordering::Relaxed);
}

fn record_realloc(old: usize, new: usize) {
    ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
    BYTES_ALLOCATED.fetch_add(new, Ordering::Relaxed);
    if new >= old {
        let grown = new - old;
        let live = LIVE_BYTES.fetch_add(grown, Ordering::Relaxed) + grown;
        bump_peak(live);
    } else {
        LIVE_BYTES.fetch_sub(old - new, Ordering::Relaxed);
    }
    // Attribute only the growth, like the process-wide live-bytes accounting.
    with_state(|state| state.record_alloc(new.saturating_sub(old)));
}

/// Snapshot the process-wide counters.
pub fn counters() -> AllocCounters {
    AllocCounters {
        allocations: ALLOCATIONS.load(Ordering::Relaxed),
        deallocations: DEALLOCATIONS.load(Ordering::Relaxed),
        bytes_allocated: BYTES_ALLOCATED.load(Ordering::Relaxed),
        live_bytes: LIVE_BYTES.load(Ordering::Relaxed),
        peak_bytes: PEAK_BYTES.load(Ordering::Relaxed),
    }
}

/// Build a report of this thread's scopes plus the process counters.
pub fn report() -> AllocReport {
    let scopes = STATE
        .try_with(|cell| {
            let state = cell.borrow();
            let mut scopes: Vec<ScopeReport> = state.totals[..state.total_count]
                .iter()
                .map(|total| ScopeReport {
                    name: total.name,
                    allocations: total.allocations,
                    bytes: total.bytes,
                })
                .collect();
            scopes.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(b.name)));
            scopes
        })
        .unwrap_or_default();
    AllocReport {
        counters: counters(),
        scopes,
    }
}

/// RAII allocation scope. Allocations made while it is alive are attributed to
/// `name` unless a nested scope is open. Scopes must be dropped in LIFO order.
#[derive(Debug)]
pub struct AllocScope {
    depth: usize,
    active: bool,
}

impl Drop for AllocScope {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        if let Some(Some(frame)) = with_state(|state| state.pop(self.depth)) {
            with_state(|state| state.add_total(frame));
        }
    }
}

/// Open a named allocation scope. `name` must be `'static` so a report can
/// outlive the scope guard.
pub fn scope(name: &'static str) -> AllocScope {
    let depth = with_state(|state| state.push(name)).unwrap_or(0);
    let active = with_state(|state| state.depth > depth).unwrap_or(false);
    AllocScope { depth, active }
}

// SAFETY: `GlobalAlloc` is implemented by forwarding every operation to the
// wrapped allocator `A`, so the pointer/layout contracts are exactly `A`'s.
// The only extra work is bookkeeping in atomics and thread-local counters,
// which never touches the returned memory.
unsafe impl<A: GlobalAlloc> GlobalAlloc for TrackingAllocator<A> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller of `alloc` guarantees `layout` is valid; we forward
        // it unchanged to the wrapped allocator.
        let pointer = unsafe { self.inner.alloc(layout) };
        if !pointer.is_null() {
            record_alloc(layout.size());
        }
        pointer
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: same contract as `alloc`; zeroing is done by the inner
        // allocator.
        let pointer = unsafe { self.inner.alloc_zeroed(layout) };
        if !pointer.is_null() {
            record_alloc(layout.size());
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: the caller guarantees `pointer` came from this allocator with
        // `layout`; forwarding preserves that contract.
        unsafe { self.inner.dealloc(pointer, layout) };
        record_dealloc(layout.size());
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller guarantees `pointer`/`layout` are live and
        // `new_size > 0`; forwarding preserves that contract.
        let new_pointer = unsafe { self.inner.realloc(pointer, layout, new_size) };
        if !new_pointer.is_null() {
            record_realloc(layout.size(), new_size);
        }
        new_pointer
    }
}

#[cfg(test)]
mod tests {
    use std::alloc::System;

    use super::{counters, report, scope, AllocReport, ScopeReport, TrackingAllocator};

    #[global_allocator]
    static ALLOCATOR: TrackingAllocator<System> = TrackingAllocator::new(System);

    fn line<'a>(report: &'a AllocReport, name: &str) -> &'a ScopeReport {
        report
            .scopes
            .iter()
            .find(|scope| scope.name == name)
            .unwrap_or_else(|| panic!("missing scope {name:?}"))
    }

    #[test]
    fn nested_scopes_attribute_exclusively() {
        {
            let _outer = scope("test.outer");
            let mut kept = Vec::<u8>::with_capacity(1024);
            kept.reserve(2048);
            {
                let _inner = scope("test.inner");
                let nested = Vec::<u8>::with_capacity(512);
                std::hint::black_box(&nested);
            }
            std::hint::black_box(&kept);
        }

        let report = report();
        assert_eq!(line(&report, "test.inner").bytes, 512);
        assert_eq!(line(&report, "test.outer").bytes, 2048, "growth only");
    }

    #[test]
    fn counters_are_monotonic() {
        let before = counters();
        let buffer = Vec::<u8>::with_capacity(128);
        std::hint::black_box(&buffer);
        let after = counters();

        assert!(after.allocations > before.allocations);
        assert!(after.deallocations >= before.deallocations);
        assert!(after.bytes_allocated >= before.bytes_allocated + 128);
        assert!(after.peak_bytes >= before.peak_bytes);
    }

    #[test]
    fn report_is_sorted_by_bytes_descending() {
        {
            let _small = scope("test.small");
            std::hint::black_box(Vec::<u8>::with_capacity(64));
        }
        {
            let _large = scope("test.large");
            std::hint::black_box(Vec::<u8>::with_capacity(4096));
        }

        let report = report();
        let small = report
            .scopes
            .iter()
            .position(|scope| scope.name == "test.small")
            .expect("small scope");
        let large = report
            .scopes
            .iter()
            .position(|scope| scope.name == "test.large")
            .expect("large scope");
        assert!(large < small, "larger scope must sort first");
    }
}
