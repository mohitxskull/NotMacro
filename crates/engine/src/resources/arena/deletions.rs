//! Deferred GPU deletion and teardown for [`Resources`].
//!
//! Names are only ever deleted here (or in `destroy_all`) on the GL thread:
//! removal methods just move handles into the pending lists.

#[cfg(feature = "render")]
use std::sync::atomic::Ordering;

use glow::HasContext;

use super::{Resources, Teardown};
use crate::resources::handles::{RenderTarget, Shader, Texture2D};
#[cfg(feature = "render")]
use crate::resources::texture_arrays::{ARRAY_DELETED, ARRAY_QUEUED};

impl Resources {
    /// Perform all deferred GPU deletions. Call once per frame on the GL thread.
    pub fn flush_deletions(&mut self, gl: &glow::Context) {
        // SAFETY: `Resources` is `!Send + !Sync`, so this runs on the GL thread
        // with its context current. Every name below was created by GL on this
        // thread and has already left the arena (removed or marked queued), so
        // each is deleted exactly once.
        unsafe {
            for tex in self.pending_textures.drain(..) {
                gl.delete_texture(tex);
            }
            for program in self.pending_programs.drain(..) {
                gl.delete_program(program);
            }
            for fb in self.pending_framebuffers.drain(..) {
                gl.delete_framebuffer(fb);
            }
        }
        // Texture-array handles can drop anywhere (e.g. inside the renderer),
        // so their names are deleted here instead of in `Drop`.
        #[cfg(feature = "render")]
        self.texture_arrays
            .retain(|record| match record.state.load(Ordering::Acquire) {
                ARRAY_QUEUED => {
                    // SAFETY: as above; the name is live and was never deleted
                    // (state was `ALIVE` until the handle dropped).
                    unsafe { gl.delete_texture(record.texture) };
                    record.state.store(ARRAY_DELETED, Ordering::Release);
                    false
                }
                ARRAY_DELETED => false,
                _ => true,
            });
    }

    /// Number of live GPU objects still owned by the arena.
    ///
    /// Deferred deletions are not counted: they left the arena and only wait
    /// for [`Resources::flush_deletions`].
    pub fn live_handles(&self) -> usize {
        self.textures.len() + self.programs.len() + self.targets.len()
    }

    /// Schedule every live object for deletion and flush it immediately.
    ///
    /// Call it while the GL context is still current (just before the
    /// window/context is destroyed) so nothing is left to the driver. Returns a
    /// `#[must_use]` [`Teardown`] token.
    #[must_use = "keep the teardown token until the GL context is gone"]
    pub fn destroy_all(&mut self, gl: &glow::Context) -> Teardown {
        let targets: Vec<RenderTarget> = self.targets.keys().collect();
        for target in targets {
            self.remove_render_target(target);
        }
        let textures: Vec<Texture2D> = self.textures.keys().collect();
        for texture in textures {
            self.remove_texture(texture);
        }
        let programs: Vec<Shader> = self.programs.keys().collect();
        for program in programs {
            self.remove_program(program);
        }
        // Texture arrays are tracked outside the slotmaps: delete whatever is
        // still alive and mark every shared state deleted so a handle dropped
        // later never queues a name for a destroyed context.
        #[cfg(feature = "render")]
        for record in self.texture_arrays.drain(..) {
            if record.state.load(Ordering::Acquire) != ARRAY_DELETED {
                // SAFETY: `Resources` is `!Send + !Sync` and `gl` is current;
                // the name is live (state was not `DELETED`).
                unsafe { gl.delete_texture(record.texture) };
                record.state.store(ARRAY_DELETED, Ordering::Release);
            }
        }
        self.flush_deletions(gl);
        debug_assert_eq!(
            self.live_handles(),
            0,
            "GPU arena still owns handles after destroy_all"
        );
        debug_assert!(
            self.pending_textures.is_empty()
                && self.pending_programs.is_empty()
                && self.pending_framebuffers.is_empty(),
            "deferred GPU deletions were not flushed by destroy_all"
        );
        #[cfg(feature = "render")]
        debug_assert!(
            self.texture_arrays.is_empty(),
            "deferred GPU deletions were not flushed by destroy_all"
        );
        Teardown::released()
    }
}
