//! Flat 2D texture array for tile rendering.
//!
//! A `GL_TEXTURE_2D_ARRAY` stores many equally sized 2D images ("layers") in one
//! texture. Tiles that share a size can then be drawn by sampling
//! `sampler2DArray` with a per-instance layer index, instead of binding a
//! different atlas per tile.
//!
//! This is additive to the single-atlas path: [`crate::renderer::DrawCommand`]
//! still has its regular 2D variants, and array sprites are a separate variant.
//!
//! # Ownership
//!
//! [`TextureArray`] owns a GL name for its whole life. It is deliberately not
//! `Copy`/`Clone`, so the name has exactly one owner. Deletion is owned by
//! [`Resources`]: [`TextureArray::new`] registers the name, `Drop` only marks it
//! queued (a destructor cannot assume a current GL context), and
//! [`Resources::flush_deletions`] performs the `glDeleteTextures`. Call
//! [`TextureArray::destroy`] for immediate deletion while the context is
//! current. This is what keeps a handle moved into the renderer queue from
//! leaking when the queue is cleared.
//!
//! # Status: public plumbing, not adopted by the game
//!
//! [`TextureArray`] is a GPU-only handle whose every method needs a live GL
//! context, so it cannot be exercised by a headless test. It is public because
//! [`DrawCommand::ArraySprite`](crate::renderer::DrawCommand::ArraySprite)
//! carries it; the game itself renders terrain from its single procedural
//! atlas rather than from array layers.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

use glow::HasContext;

use crate::context::GlContext;
use crate::error::EngineError;
use crate::resources::{FilterMode, Resources, ARRAY_ALIVE, ARRAY_DELETED, ARRAY_QUEUED};

/// Handle to a GPU `GL_TEXTURE_2D_ARRAY` plus its dimensions.
///
/// The handle is move-only, but the GL name is owned by `Resources`: see the
/// module docs. Equality compares the GL name and dimensions, which is what the
/// batcher needs to group identical slices.
#[doc(hidden)]
#[derive(Debug)]
pub struct TextureArray {
    texture: glow::Texture,
    width: u32,
    height: u32,
    layers: u32,
    /// Shared with `Resources`; see [`ARRAY_ALIVE`], [`ARRAY_QUEUED`], [`ARRAY_DELETED`].
    state: Arc<AtomicU8>,
}

impl PartialEq for TextureArray {
    fn eq(&self, other: &Self) -> bool {
        self.texture == other.texture
            && self.width == other.width
            && self.height == other.height
            && self.layers == other.layers
    }
}

impl Eq for TextureArray {}

impl Drop for TextureArray {
    fn drop(&mut self) {
        // No GL here: the destructor may run on any thread, at any time. Mark
        // the name for deletion by the next `Resources::flush_deletions`.
        let _ = self.state.compare_exchange(
            ARRAY_ALIVE,
            ARRAY_QUEUED,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

impl TextureArray {
    /// Allocate an RGBA8 2D array with `layers` uninitialised slices.
    ///
    /// The GL name is registered in `resources` for deferred deletion. All GPU
    /// calls are made on the calling thread through a [`GlContext`] capability
    /// token, so the context is current and thread-bound. Dimensions and the
    /// layer count must be non-zero.
    pub fn new(
        gl: &GlContext<'_>,
        resources: &mut Resources,
        width: u32,
        height: u32,
        layers: u32,
        filter: FilterMode,
    ) -> Result<Self, EngineError> {
        if width == 0 || height == 0 || layers == 0 {
            return Err(EngineError::message(
                "texture array dimensions must be non-zero",
            ));
        }

        let filter = match filter {
            FilterMode::Nearest => glow::NEAREST,
            FilterMode::Linear => glow::LINEAR,
        };

        let gl = gl.glow();
        // SAFETY: `GlContext` can only be created on the thread that owns the
        // live GL context, and `resources` is `!Send + !Sync`, so the context
        // is current here. The texture is registered with `Resources` below,
        // which owns its deletion.
        let texture = unsafe {
            let texture = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D_ARRAY, Some(texture));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.tex_image_3d(
                glow::TEXTURE_2D_ARRAY,
                0,
                glow::RGBA8 as i32,
                width as i32,
                height as i32,
                layers as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D_ARRAY,
                glow::TEXTURE_MIN_FILTER,
                filter as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D_ARRAY,
                glow::TEXTURE_MAG_FILTER,
                filter as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D_ARRAY,
                glow::TEXTURE_WRAP_S,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D_ARRAY,
                glow::TEXTURE_WRAP_T,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.bind_texture(glow::TEXTURE_2D_ARRAY, None);
            texture
        };

        let state = Arc::new(AtomicU8::new(ARRAY_ALIVE));
        resources.track_texture_array(texture, Arc::clone(&state));

        Ok(Self {
            texture,
            width,
            height,
            layers,
            state,
        })
    }

    /// Upload one RGBA8 layer. `pixels` must be `width * height * 4` bytes.
    pub fn upload_layer(
        &self,
        gl: &GlContext<'_>,
        layer: u32,
        pixels: &[u8],
    ) -> Result<(), EngineError> {
        if layer >= self.layers {
            return Err(EngineError::message(format!(
                "layer {layer} out of range (array has {} layers)",
                self.layers
            )));
        }
        let expected = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| EngineError::message("texture array dimensions overflow"))?;
        if pixels.len() != expected {
            return Err(EngineError::message(format!(
                "layer buffer has {} bytes, expected {expected}",
                pixels.len()
            )));
        }

        let gl = gl.glow();
        // SAFETY: `GlContext` guarantees the owning thread with a current
        // context, `self.texture` is live (owned by this handle, not destroyed),
        // `layer` was range-checked and `pixels` has the exact expected size.
        unsafe {
            gl.bind_texture(glow::TEXTURE_2D_ARRAY, Some(self.texture));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.tex_sub_image_3d(
                glow::TEXTURE_2D_ARRAY,
                0,
                0,
                0,
                layer as i32,
                self.width as i32,
                self.height as i32,
                1,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(pixels)),
            );
            gl.bind_texture(glow::TEXTURE_2D_ARRAY, None);
        }
        Ok(())
    }

    /// Raw GL texture name, for binding to `GL_TEXTURE_2D_ARRAY`.
    pub fn raw(&self) -> glow::Texture {
        self.texture
    }

    /// Width of every layer in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height of every layer in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Number of layers.
    pub fn layers(&self) -> u32 {
        self.layers
    }

    /// Stable sort key for `(array, layer)` used by the batcher.
    ///
    /// The high bit distinguishes array slices from ordinary 2D texture keys,
    /// then the GL name and the layer index follow. No hashing is involved.
    pub fn sort_key(&self, layer: u32) -> u64 {
        let name = u64::from(self.texture.0.get());
        (1u64 << 63) | (name << 32) | u64::from(layer)
    }

    /// Delete the GPU texture now. Consumes the handle; the tracking record is
    /// marked deleted so the deferred flush does not delete it a second time.
    pub fn destroy(self, gl: &GlContext<'_>) {
        if self
            .state
            .compare_exchange(
                ARRAY_ALIVE,
                ARRAY_DELETED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
        {
            // SAFETY: `GlContext` guarantees the owning thread with a current
            // context, and the successful compare-exchange proves this handle
            // still owned a live, never-deleted GL name.
            unsafe { gl.glow().delete_texture(self.texture) };
        }
    }
}
