//! Lightweight, opt-in CPU profiler for development.
//!
//! The profiler is a plain value: create one with [`Profiler::new`], wrap the
//! code you want to measure in a [`Scope`] and inspect the aggregates with
//! [`Profiler::report`]. There is no global registry and no background thread,
//! so an unused profiler costs nothing at all and a live one only pays for the
//! scopes that are actually entered.
//!
//! ```
//! use notmacro_engine::profiler::Profiler;
//!
//! let profiler = Profiler::new();
//! {
//!     let _scope = profiler.scope("update");
//!     // ... work ...
//! }
//! for sample in profiler.report() {
//!     println!("{}: {} calls, {} ns total", sample.name, sample.calls, sample.total_ns);
//! }
//! ```
//!
//! # Semantics
//!
//! Each scope records its **whole** elapsed time under its own name, so nested
//! scopes are inclusive: an outer scope's total also contains the time spent in
//! the inner ones. Scopes are independent and can be nested, sequential or
//! overlap freely; every entry aggregates `calls`, `total_ns` and `max_ns`.
//!
//! # When not to use it
//!
//! This is a development aid, not a production facility. It reads the wall
//! clock ([`std::time::Instant`]), so it is **not** suitable for:
//!
//! - the audio callback, which must stay allocation- and lock-free and meet a
//!   hard real-time deadline;
//! - the simulation, whose determinism contract forbids observing wall-clock
//!   time (see [`crate::sim`]).
//!
//! Use it around frame work, asset baking or other non-deterministic host code.

use std::cell::{Cell, RefCell};
use std::time::Instant;

/// One aggregated line of a [`Profiler::report`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sample {
    /// Scope name this line aggregates.
    pub name: String,
    /// Number of completed scopes with this name.
    pub calls: u64,
    /// Sum of every scope's elapsed nanoseconds.
    pub total_ns: u64,
    /// Longest single scope, in nanoseconds.
    pub max_ns: u64,
}

/// Mutable accumulator behind a [`Sample`].
#[derive(Debug, Default)]
struct Entry {
    name: String,
    calls: u64,
    total_ns: u64,
    max_ns: u64,
}

/// An explicit, self-contained CPU profiler.
///
/// All state is owned by the value; pass a `&Profiler` to the code you want to
/// measure and create scopes from it. `Profiler` uses interior mutability so
/// scopes can nest and coexist while holding only a shared borrow.
///
/// Profiling can be switched off at runtime with [`Profiler::set_enabled`].
/// While disabled, [`Profiler::scope`] neither reads the clock nor touches the
/// entry table, so it costs a single boolean check.
#[derive(Debug)]
pub struct Profiler {
    entries: RefCell<Vec<Entry>>,
    /// Bumped by [`Profiler::reset`] so scopes that started before the reset
    /// are discarded instead of writing into reused slots.
    generation: Cell<u64>,
    /// When false, scopes are inert. A `Cell` so callers holding `&Profiler`
    /// (for example the game's per-frame toggle) can flip it.
    enabled: Cell<bool>,
}

impl Default for Profiler {
    fn default() -> Self {
        Self {
            entries: RefCell::new(Vec::new()),
            generation: Cell::new(0),
            enabled: Cell::new(true),
        }
    }
}

impl Profiler {
    /// Create an empty, enabled profiler.
    pub fn new() -> Self {
        Self::default()
    }

    /// Enable or disable collection. Previously recorded samples are kept.
    ///
    /// Disabling only affects scopes started afterwards: a scope that is
    /// already alive still records its elapsed time when dropped.
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.set(enabled);
    }

    /// Whether new scopes are currently recorded.
    pub fn is_enabled(&self) -> bool {
        self.enabled.get()
    }

    /// Start timing a scope called `name`.
    ///
    /// The returned guard records its elapsed time when dropped, so bind it to
    /// a variable (`let _scope = profiler.scope("name");`) rather than
    /// discarding it immediately. When the profiler is disabled the guard is
    /// inert and no clock is read.
    pub fn scope(&self, name: &str) -> Scope<'_> {
        if !self.enabled.get() {
            return Scope {
                profiler: self,
                index: 0,
                generation: self.generation.get(),
                start: None,
            };
        }
        let index = {
            let mut entries = self.entries.borrow_mut();
            match entries.iter().position(|entry| entry.name == name) {
                Some(index) => index,
                None => {
                    entries.push(Entry {
                        name: name.to_owned(),
                        ..Entry::default()
                    });
                    entries.len() - 1
                }
            }
        };
        Scope {
            profiler: self,
            index,
            generation: self.generation.get(),
            start: Some(Instant::now()),
        }
    }

    /// Aggregated samples, sorted by total time descending (ties by name).
    ///
    /// The report is a snapshot: later scopes do not change it.
    pub fn report(&self) -> Vec<Sample> {
        let entries = self.entries.borrow();
        let mut samples: Vec<Sample> = entries
            .iter()
            .map(|entry| Sample {
                name: entry.name.clone(),
                calls: entry.calls,
                total_ns: entry.total_ns,
                max_ns: entry.max_ns,
            })
            .collect();
        samples.sort_by(|a, b| {
            b.total_ns
                .cmp(&a.total_ns)
                .then_with(|| a.name.cmp(&b.name))
        });
        samples
    }

    /// Discard every sample.
    ///
    /// Scopes that are still alive when this is called are dropped without
    /// being recorded; scopes created afterwards start from a clean slate.
    pub fn reset(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.entries.borrow_mut().clear();
    }

    /// True when no scope has been recorded yet.
    pub fn is_empty(&self) -> bool {
        self.entries.borrow().is_empty()
    }
}

/// RAII guard created by [`Profiler::scope`].
///
/// Records the elapsed time into its profiler when dropped. Keeping the guard
/// alive is what keeps the scope open; dropping it early ends the measurement.
#[derive(Debug)]
pub struct Scope<'a> {
    profiler: &'a Profiler,
    index: usize,
    generation: u64,
    /// `None` for an inert scope created while the profiler was disabled.
    start: Option<Instant>,
}

impl Drop for Scope<'_> {
    fn drop(&mut self) {
        let Some(start) = self.start else {
            return;
        };
        let elapsed_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);

        // A reset invalidated the slot this scope refers to.
        if self.profiler.generation.get() != self.generation {
            return;
        }

        if let Some(entry) = self.profiler.entries.borrow_mut().get_mut(self.index) {
            entry.calls = entry.calls.saturating_add(1);
            entry.total_ns = entry.total_ns.saturating_add(elapsed_ns);
            entry.max_ns = entry.max_ns.max(elapsed_ns);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Profiler;

    fn sample<'a>(report: &'a [super::Sample], name: &str) -> &'a super::Sample {
        report
            .iter()
            .find(|sample| sample.name == name)
            .unwrap_or_else(|| panic!("missing sample {name:?}"))
    }

    #[test]
    fn nested_scopes_accumulate_to_their_own_names() {
        let profiler = Profiler::new();
        {
            let _outer = profiler.scope("outer");
            {
                let _inner = profiler.scope("inner");
            }
            {
                let _inner = profiler.scope("inner");
            }
        }

        let report = profiler.report();
        assert_eq!(report.len(), 2);

        let outer = sample(&report, "outer");
        let inner = sample(&report, "inner");
        assert_eq!(outer.calls, 1);
        assert_eq!(inner.calls, 2);

        // Scopes are inclusive: the outer span covers both inner spans.
        assert!(outer.total_ns >= inner.total_ns);
        assert!(outer.max_ns >= inner.max_ns);
    }

    #[test]
    fn repeated_scopes_share_one_entry() {
        let profiler = Profiler::new();
        for _ in 0..5 {
            let _scope = profiler.scope("work");
        }

        let report = profiler.report();
        assert_eq!(report.len(), 1);
        assert_eq!(report[0].name, "work");
        assert_eq!(report[0].calls, 5);
        assert!(report[0].max_ns <= report[0].total_ns);
    }

    #[test]
    fn reset_clears_all_samples() {
        let profiler = Profiler::new();
        {
            let _scope = profiler.scope("work");
        }
        assert!(!profiler.is_empty());
        assert_eq!(profiler.report().len(), 1);

        profiler.reset();
        assert!(profiler.is_empty());
        assert!(profiler.report().is_empty());

        // Profiling after a reset starts clean.
        {
            let _scope = profiler.scope("work");
        }
        let report = profiler.report();
        assert_eq!(report.len(), 1);
        assert_eq!(report[0].calls, 1);
    }

    #[test]
    fn scope_alive_across_reset_is_discarded() {
        let profiler = Profiler::new();
        let scope = profiler.scope("stale");
        profiler.reset();
        drop(scope);
        assert!(profiler.report().is_empty());
    }

    #[test]
    fn disabled_profiler_records_nothing_until_reenabled() {
        let profiler = Profiler::new();
        profiler.set_enabled(false);
        assert!(!profiler.is_enabled());
        {
            let _scope = profiler.scope("skipped");
        }
        assert!(
            profiler.report().is_empty(),
            "disabled scopes must be inert"
        );

        profiler.set_enabled(true);
        {
            let _scope = profiler.scope("kept");
        }
        let report = profiler.report();
        assert_eq!(report.len(), 1);
        assert_eq!(report[0].name, "kept");
        assert_eq!(report[0].calls, 1);
    }

    #[test]
    fn report_is_sorted_by_total_descending() {
        let profiler = Profiler::new();
        {
            let _a = profiler.scope("a");
            let mut spin = 0u64;
            for i in 0..10_000 {
                spin = spin.wrapping_add(i);
            }
            std::hint::black_box(spin);
        }
        {
            let _b = profiler.scope("b");
        }

        let report = profiler.report();
        assert_eq!(report.len(), 2);
        assert!(report[0].total_ns >= report[1].total_ns);
    }
}
