//! The GPU resource arena and deferred deletion.

use std::marker::PhantomData;
#[cfg(feature = "render")]
use std::sync::atomic::AtomicU8;
#[cfg(feature = "render")]
use std::sync::Arc;

use glow::HasContext;
use slotmap::SlotMap;

use crate::error::EngineError;

use super::handles::{RenderTarget, Shader, Texture2D};
#[cfg(feature = "render")]
use super::texture_arrays::TrackedTextureArray;

mod deletions;

/// Filtering mode for a newly created texture.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FilterMode {
    /// Crisp pixel-art sampling (recommended for the procedural atlas).
    Nearest,
    /// Smooth sampling.
    Linear,
}

impl FilterMode {
    fn as_gl(self) -> u32 {
        match self {
            FilterMode::Nearest => glow::NEAREST,
            FilterMode::Linear => glow::LINEAR,
        }
    }
}

/// Colour format of a render-target attachment.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RenderTargetFormat {
    /// 8-bit normalized RGBA: the default, enough for LDR passes.
    Rgba8,
    /// 16-bit float RGBA: HDR accumulation, so light values above `1.0` survive.
    Rgba16F,
}

impl RenderTargetFormat {
    /// `(internal format, pixel format, pixel type)` for `glTexImage2D`.
    fn gl(self) -> (i32, u32, u32) {
        match self {
            RenderTargetFormat::Rgba8 => (glow::RGBA8 as i32, glow::RGBA, glow::UNSIGNED_BYTE),
            RenderTargetFormat::Rgba16F => (glow::RGBA16F as i32, glow::RGBA, glow::FLOAT),
        }
    }
}

/// A framebuffer plus the colour texture it renders into.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RenderTargetObject {
    /// The colour attachment, usable as a normal texture handle.
    pub(crate) texture: Texture2D,
    /// The underlying framebuffer object.
    pub(crate) framebuffer: glow::Framebuffer,
}

/// Proof that a GPU owner released the handles it was responsible for.
///
/// `#[must_use]`, so ignoring the token is a warning rather than a silent
/// leak. Keep it in scope until the GL context is gone.
#[must_use = "bind the teardown token so GPU destruction cannot be silently skipped"]
#[derive(Debug)]
pub struct Teardown(());

impl Teardown {
    /// Token for a completed teardown.
    pub(crate) const fn released() -> Self {
        Self(())
    }
}

/// Owns all GPU resources. Create one per window and keep it on the GL thread.
///
/// The hidden `PhantomData<*mut ()>` makes it `!Send + !Sync`, so safe code
/// cannot move it to (or share it with) another thread: every method is
/// guaranteed to run on the thread that owns the GL context. A bare
/// `&glow::Context` does not give that guarantee (`glow::Context` is `Send`).
#[derive(Default)]
pub struct Resources {
    textures: SlotMap<Texture2D, glow::Texture>,
    programs: SlotMap<Shader, glow::Program>,
    targets: SlotMap<RenderTarget, RenderTargetObject>,

    pending_textures: Vec<glow::Texture>,
    pending_programs: Vec<glow::Program>,
    pending_framebuffers: Vec<glow::Framebuffer>,
    /// Texture arrays whose handles may have been dropped, awaiting deletion.
    #[cfg(feature = "render")]
    texture_arrays: Vec<TrackedTextureArray>,

    /// Pins `Resources` to the GL thread (see the type-level docs).
    _thread_bound: PhantomData<*mut ()>,
}

impl Resources {
    /// Create an empty arena. No GPU calls are made here.
    pub fn new() -> Self {
        Self {
            textures: SlotMap::with_key(),
            programs: SlotMap::with_key(),
            targets: SlotMap::with_key(),
            pending_textures: Vec::new(),
            pending_programs: Vec::new(),
            pending_framebuffers: Vec::new(),
            #[cfg(feature = "render")]
            texture_arrays: Vec::new(),
            _thread_bound: PhantomData,
        }
    }

    /// Upload a new RGBA8 texture.
    ///
    /// `pixels` must contain exactly `width * height * 4` bytes when `Some`,
    /// arranged top-to-bottom, left-to-right. Pass `None` for an uninitialised
    /// texture (a render-target attachment). The GL context must be current.
    pub fn create_texture(
        &mut self,
        gl: &glow::Context,
        width: u32,
        height: u32,
        pixels: Option<&[u8]>,
        filter: FilterMode,
    ) -> Result<Texture2D, EngineError> {
        self.create_texture_format(gl, width, height, pixels, filter, RenderTargetFormat::Rgba8)
    }

    /// Shared implementation of [`Resources::create_texture`] with a format.
    fn create_texture_format(
        &mut self,
        gl: &glow::Context,
        width: u32,
        height: u32,
        pixels: Option<&[u8]>,
        filter: FilterMode,
        format: RenderTargetFormat,
    ) -> Result<Texture2D, EngineError> {
        if width == 0 || height == 0 {
            return Err(EngineError::message("texture dimensions must be non-zero"));
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| EngineError::message("texture dimensions overflow"))?;
        if let Some(bytes) = pixels {
            if bytes.len() != expected {
                return Err(EngineError::message(format!(
                    "texture pixel buffer has {} bytes, expected {}",
                    bytes.len(),
                    expected
                )));
            }
            if format != RenderTargetFormat::Rgba8 {
                return Err(EngineError::message(
                    "only RGBA8 textures accept a byte upload",
                ));
            }
        }
        let (internal, pixel_format, pixel_type) = format.gl();

        // SAFETY: `Resources` is `!Send + !Sync`, so this runs on the thread
        // that owns the GL context, and engine GPU work is only driven while
        // that context is current. `pixels` was length-checked above (and is
        // only used for RGBA8), and the texture created here is owned by the
        // arena.
        let tex = unsafe {
            let texture = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                internal,
                width as i32,
                height as i32,
                0,
                pixel_format,
                pixel_type,
                glow::PixelUnpackData::Slice(pixels),
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MIN_FILTER,
                filter.as_gl() as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MAG_FILTER,
                filter.as_gl() as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_S,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_WRAP_T,
                glow::CLAMP_TO_EDGE as i32,
            );
            gl.bind_texture(glow::TEXTURE_2D, None);
            texture
        };

        Ok(self.textures.insert(tex))
    }

    /// Allocate an empty RGBA8 texture without uploading pixel data.
    pub fn create_empty_texture(
        &mut self,
        gl: &glow::Context,
        width: u32,
        height: u32,
        filter: FilterMode,
    ) -> Result<Texture2D, EngineError> {
        self.create_texture(gl, width, height, None, filter)
    }

    /// Resolve a texture handle to its raw GL object, if still alive.
    pub fn get_texture(&self, handle: Texture2D) -> Option<glow::Texture> {
        self.textures.get(handle).copied()
    }

    /// Schedule a texture for deletion. The GPU object is freed by
    /// [`Resources::flush_deletions`], never here.
    ///
    /// Returns `true` if the handle was live.
    pub fn remove_texture(&mut self, handle: Texture2D) -> bool {
        if let Some(tex) = self.textures.remove(handle) {
            self.pending_textures.push(tex);
            true
        } else {
            false
        }
    }

    /// Compile and link a shader program, register it, and return its handle.
    ///
    /// Compilation/linking errors are returned with the driver's info log.
    pub fn create_program(
        &mut self,
        gl: &glow::Context,
        vertex_src: &str,
        fragment_src: &str,
    ) -> Result<Shader, EngineError> {
        let program = super::create_program(gl, vertex_src, fragment_src)?;
        Ok(self.programs.insert(program))
    }

    /// Resolve a shader handle to its raw GL program, if still alive.
    pub fn get_program(&self, handle: Shader) -> Option<glow::Program> {
        self.programs.get(handle).copied()
    }

    /// Schedule a program for deletion. Returns `true` if the handle was live.
    pub fn remove_program(&mut self, handle: Shader) -> bool {
        if let Some(program) = self.programs.remove(handle) {
            self.pending_programs.push(program);
            true
        } else {
            false
        }
    }

    /// Create an off-screen RGBA8 colour target with an attached framebuffer.
    pub fn create_render_target(
        &mut self,
        gl: &glow::Context,
        width: u32,
        height: u32,
        filter: FilterMode,
    ) -> Result<RenderTarget, EngineError> {
        self.create_render_target_format(gl, width, height, filter, RenderTargetFormat::Rgba8)
    }

    /// Create an off-screen colour target with `format` and an attached
    /// framebuffer.
    ///
    /// Use [`RenderTargetFormat::Rgba16F`] for HDR accumulation (light values
    /// above `1.0`); it is only colour-renderable when the driver exposes
    /// half-float colour buffers, in which case this returns a framebuffer
    /// error and the caller can fall back to [`RenderTargetFormat::Rgba8`].
    pub fn create_render_target_format(
        &mut self,
        gl: &glow::Context,
        width: u32,
        height: u32,
        filter: FilterMode,
        format: RenderTargetFormat,
    ) -> Result<RenderTarget, EngineError> {
        let texture = self.create_texture_format(gl, width, height, None, filter, format)?;
        let gl_tex = self
            .textures
            .get(texture)
            .copied()
            .ok_or_else(|| EngineError::message("missing texture"))?;

        // SAFETY: `Resources` is `!Send + !Sync`, so this runs on the GL thread
        // with its context current. `gl_tex` is a live texture owned by the
        // arena, and the framebuffer is either stored in `targets` or deleted
        // on the error path below.
        let framebuffer = unsafe {
            let fb = gl.create_framebuffer()?;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fb));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(gl_tex),
                0,
            );
            let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            if status != glow::FRAMEBUFFER_COMPLETE {
                gl.delete_framebuffer(fb);
                // The colour texture was already registered in the arena.
                // Schedule it for deletion too, otherwise the failed target
                // would leak it forever.
                if let Some(tex) = self.textures.remove(texture) {
                    self.pending_textures.push(tex);
                }
                // Structured so callers can tell "this format is not
                // colour-renderable" apart from genuine allocation failures.
                return Err(EngineError::FramebufferIncomplete { status });
            }
            fb
        };

        Ok(self.targets.insert(RenderTargetObject {
            texture,
            framebuffer,
        }))
    }

    /// Inspect a render target (texture handle, framebuffer, dimensions).
    #[cfg(feature = "render")]
    pub(crate) fn get_render_target(&self, handle: RenderTarget) -> Option<&RenderTargetObject> {
        self.targets.get(handle)
    }

    /// Schedule a render target (and its colour texture) for deletion.
    pub fn remove_render_target(&mut self, handle: RenderTarget) -> bool {
        if let Some(target) = self.targets.remove(handle) {
            self.pending_framebuffers.push(target.framebuffer);
            // The colour texture lives in the texture arena; remove it too.
            if let Some(tex) = self.textures.remove(target.texture) {
                self.pending_textures.push(tex);
            }
            true
        } else {
            false
        }
    }

    /// Track a texture array's GL name so it is deleted after its handle drops.
    ///
    /// `TextureArray::new` registers here; the next [`Resources::flush_deletions`]
    /// deletes queued names. This closes the leak where a handle moved into the
    /// renderer queue was dropped without ever reaching `destroy`.
    #[cfg(feature = "render")]
    pub(crate) fn track_texture_array(&mut self, texture: glow::Texture, state: Arc<AtomicU8>) {
        self.texture_arrays
            .push(TrackedTextureArray { texture, state });
    }
}
