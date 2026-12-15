//! Lifecycle tracking for texture-array GL names.
//!
//! [`TextureArray`](crate::renderer::TextureArray) owns a GL name for its whole
//! life, but its destructor cannot call GL (it may run on any thread, with no
//! current context). The handle and [`Resources`](super::Resources) therefore
//! share an `AtomicU8`: `Drop` marks the name queued and
//! [`Resources::flush_deletions`](super::Resources::flush_deletions) deletes it
//! on the GL thread.

use std::sync::atomic::AtomicU8;
use std::sync::Arc;

/// The handle is alive and the GL name must not be deleted.
pub(crate) const ARRAY_ALIVE: u8 = 0;
/// The handle was dropped; the GL name waits for the next flush.
pub(crate) const ARRAY_QUEUED: u8 = 1;
/// Already deleted (or the arena is gone); nothing to do.
pub(crate) const ARRAY_DELETED: u8 = 2;

/// One texture-array GL name tracked by `Resources` for deferred deletion.
pub(crate) struct TrackedTextureArray {
    pub(crate) texture: glow::Texture,
    pub(crate) state: Arc<AtomicU8>,
}
