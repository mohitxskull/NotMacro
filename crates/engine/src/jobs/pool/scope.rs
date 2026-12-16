//! Scoped job submission: `Scope`, its `Clone` and `spawn`.

use super::*;

impl<'scope> Clone for Scope<'scope> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
            state: Arc::clone(&self.state),
            marker: PhantomData,
        }
    }
}

impl<'scope> Scope<'scope> {
    /// Queues `job`, which may borrow data living at least as long as `'scope`.
    ///
    /// # Panics
    ///
    /// Panics if the scope has already finished: once its body returned and
    /// every job completed, no further job may borrow the scope's data.
    pub fn spawn<F>(&self, job: F)
    where
        F: FnOnce() + Send + 'scope,
    {
        {
            let mut pending = lock(&self.state.pending);
            assert!(*pending != CLOSED, "cannot spawn into a finished scope");
            *pending += 1;
        }
        let wrapper_state = Arc::clone(&self.state);
        let wrapper_inner = Arc::clone(&self.inner);
        // SAFETY: `Scope` is invariant in `'scope`, and `JobPool::scope`
        // closes the counter (sets it to `CLOSED`) only after `pending` reached
        // zero, refusing any later spawn. Every job increments `pending` before
        // it is queued and a `JobCompletion` guard decrements it after it
        // finishes (even on unwind), and a descendant increments it before its
        // parent decrements, so the counter cannot reach zero while any job that
        // borrows `'scope` data can still run. The `scope` body also waits on the
        // panic path, so borrowed data is alive for every use even when a job
        // unwinds. The erased lifetime is never observed by the job itself.
        let job: Job =
            unsafe { std::mem::transmute::<Box<dyn FnOnce() + Send + 'scope>, Job>(Box::new(job)) };
        push(
            &self.inner,
            Box::new(move || {
                let _completion = JobCompletion {
                    state: Arc::clone(&wrapper_state),
                    inner: Arc::clone(&wrapper_inner),
                };
                if let Err(payload) = catch_unwind(AssertUnwindSafe(job)) {
                    let mut slot = lock(&wrapper_state.panic);
                    if slot.is_none() {
                        *slot = Some(payload);
                    }
                }
            }),
        );
    }
}
