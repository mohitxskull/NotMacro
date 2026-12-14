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
//! # Status: hidden, not adopted by the game
//!
//! [`TextureArray`] is deliberately `#[doc(hidden)]`: it is a GPU-only handle
//! whose every method needs a live GL context, so it cannot be exercised by a
//! headless test, and the game renders terrain from its single procedural atlas
//! (see `crates/game/src/app/render.rs`) rather than from array layers. The
//! renderer's `ArraySprite` path already consumes it, so hiding it keeps the
//! public surface honest instead of advertising an untested API. If terrain
//! layers ever move to a texture array this module is the place to start.
//!
//! # Ownership
//!
//! [`TextureArray`] is a move-only handle that owns the GL name. Call
//! [`TextureArray::destroy`] exactly once, on the GL thread while the context is
//! current, when the array is no longer needed. It is intentionally not tied to
//! [`crate::resources::Resources`] because that arena only stores
//! `GL_TEXTURE_2D` objects.

use glow::HasContext;

use crate::error::EngineError;
use crate::resources::FilterMode;

/// Handle to a GPU `GL_TEXTURE_2D_ARRAY` plus its dimensions.
///
/// This type is deliberately **not** `Copy` or `Clone`: duplicating the handle
/// would give the same GL name two owners and make a double `destroy` possible.
///
/// ```compile_fail
/// use notmacro_engine::renderer::TextureArray;
/// fn assert_copy<T: Copy>() {}
/// assert_copy::<TextureArray>();
/// ```
#[doc(hidden)]
#[derive(Debug, Eq, PartialEq)]
pub struct TextureArray {
    texture: glow::Texture,
    width: u32,
    height: u32,
    layers: u32,
}

impl TextureArray {
    /// Allocate an RGBA8 2D array with `layers` uninitialised slices.
    ///
    /// All GPU calls are made on the calling thread while the GL context is
    /// current. Dimensions and the layer count must be non-zero.
    pub fn new(
        gl: &glow::Context,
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

        Ok(Self {
            texture,
            width,
            height,
            layers,
        })
    }

    /// Upload one RGBA8 layer. `pixels` must be `width * height * 4` bytes.
    pub fn upload_layer(
        &self,
        gl: &glow::Context,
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

    /// Delete the GPU texture. Call once, on the GL thread, with the context
    /// current.
    pub fn destroy(self, gl: &glow::Context) {
        unsafe {
            gl.delete_texture(self.texture);
        }
    }
}
