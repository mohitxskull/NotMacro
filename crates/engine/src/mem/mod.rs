//! Memory primitives and allocation observability.
//!
//! - [`Arena`] / [`TypedArena`]: bump allocation over reusable storage.
//! - [`TransientArena`]: double-buffered arena for per-frame scratch data.
//! - [`TrackingAllocator`]: a `GlobalAlloc` wrapper with counters and per-scope
//!   attribution.
//! - [`MemoryBudget`]: named byte budgets with checked accounting.

pub mod arena;
pub mod budget;
pub mod tracking;
pub mod transient;

pub use arena::{Arena, TypedArena};
pub use budget::{BudgetError, BudgetReport, MemoryBudget, MemoryCategory};
pub use tracking::{
    counters, report, scope, AllocCounters, AllocReport, AllocScope, ScopeReport, TrackingAllocator,
};
pub use transient::TransientArena;
