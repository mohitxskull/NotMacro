//! Per-thread bookkeeping for nested scopes.

use std::cell::Cell;

thread_local! {
    /// Number of job bodies on this thread's stack.
    ///
    /// A thread that is itself inside a job (a nested scope) must be allowed to
    /// help run queued work even when every worker slot is taken: its own job
    /// is blocked in the scope, so refusing help would deadlock a one-worker
    /// pool. A plain `Cell` keeps this TLS destructor-free.
    static JOB_DEPTH: Cell<usize> = const { Cell::new(0) };
}

pub(super) fn job_depth() -> usize {
    JOB_DEPTH.try_with(Cell::get).unwrap_or(0)
}

/// Marks the current thread as executing a job for as long as it lives.
pub(super) struct JobDepthGuard;

impl JobDepthGuard {
    pub(super) fn enter() -> Self {
        let _ = JOB_DEPTH.try_with(|depth| depth.set(depth.get() + 1));
        Self
    }
}

impl Drop for JobDepthGuard {
    fn drop(&mut self) {
        let _ = JOB_DEPTH.try_with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}
