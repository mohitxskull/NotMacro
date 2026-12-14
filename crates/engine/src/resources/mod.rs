//! GPU resource arena.
//!
//! This module owns every long-lived OpenGL object used by the engine. Handles
//! are generational (`slotmap`) so a stale handle can never silently address a
//! recycled GPU object.
//!
//! # Threading
//!
//! `glow` contexts are *not* generally safe to share across threads. All
//! methods in this module that create or destroy GPU objects take an explicit
//! `&glow::Context` and **must be called on the main (GL) thread** while that
//! context is current. No globals, thread-locals or `static mut` are used.
//!
//! Destruction is deferred: [`Resources::remove_texture`] (and its siblings)
//! only *schedule* deletion. The actual `glDelete*` calls happen in
//! [`Resources::flush_deletions`], which integration should call once per frame
//! on the main thread. This keeps GPU frees deterministic and off the hot path.
//!
//! # Layout
//!
//! - `handles`: the generational texture, shader and render-target handles.
//! - `arena`: [`Resources`], the colour-target record and deferred deletion.
//! - `program`: the standalone GLSL compile-and-link helper.

mod arena;
mod handles;
mod program;

pub use arena::{FilterMode, Resources};
pub use handles::{RenderTarget, Shader, Texture2D};

// Low-level GPU plumbing: public for engine internals and tools, but not part
// of the game contract.
#[doc(hidden)]
pub use arena::{RenderTargetObject, Teardown};
#[doc(hidden)]
pub use program::create_program;
