//! The GPU resource arena and deferred deletion.

use glow::HasContext;
use slotmap::SlotMap;

use crate::error::EngineError;

use super::handles::{RenderTarget, Shader, Texture2D};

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

/// A framebuffer plus the colour texture it renders into.
#[derive(Clone, Copy, Debug)]
pub struct RenderTargetObject {
    /// The colour attachment, usable as a normal texture handle.
    pub texture: Texture2D,
    /// The underlying framebuffer object.
    pub framebuffer: glow::Framebuffer,
    /// Colour attachment width in pixels.
    pub width: u32,
    /// Colour attachment height in pixels.
    pub height: u32,
}

/// Proof that a GPU owner released the handles it was responsible for.
///
/// The type is `#[must_use]`, so forgetting to bind the value returned by a
/// destruction path is a warning rather than a silent leak. Keep the token in
/// scope until the GL context is gone.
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
pub struct Resources {
    textures: SlotMap<Texture2D, glow::Texture>,
    programs: SlotMap<Shader, glow::Program>,
    targets: SlotMap<RenderTarget, RenderTargetObject>,

    pending_textures: Vec<glow::Texture>,
    pending_programs: Vec<glow::Program>,
    pending_framebuffers: Vec<glow::Framebuffer>,
}

impl Default for Resources {
    fn default() -> Self {
        Self::new()
    }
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
        }
    }

    /// Upload a new RGBA8 texture.
    ///
    /// `pixels` must contain exactly `width * height * 4` bytes when `Some`,
    /// arranged top-to-bottom, left-to-right. Pass `None` to allocate an
    /// uninitialised texture (useful as a render-target attachment).
    ///
    /// All GPU calls are `unsafe` internally but this method is safe to call;
    /// the GL context must be current on this thread.
    pub fn create_texture(
        &mut self,
        gl: &glow::Context,
        width: u32,
        height: u32,
        pixels: Option<&[u8]>,
        filter: FilterMode,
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
        }

        let tex = unsafe {
            let texture = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                width as i32,
                height as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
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
        let texture = self.create_empty_texture(gl, width, height, filter)?;
        let gl_tex = self
            .textures
            .get(texture)
            .copied()
            .ok_or_else(|| EngineError::message("missing texture"))?;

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
                return Err(EngineError::message(format!(
                    "framebuffer incomplete (status 0x{status:X})"
                )));
            }
            fb
        };

        Ok(self.targets.insert(RenderTargetObject {
            texture,
            framebuffer,
            width,
            height,
        }))
    }

    /// Inspect a render target (texture handle, framebuffer, dimensions).
    pub fn get_render_target(&self, handle: RenderTarget) -> Option<&RenderTargetObject> {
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

    /// Perform all deferred GPU deletions. Call once per frame on the GL thread.
    pub fn flush_deletions(&mut self, gl: &glow::Context) {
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
    }

    /// Number of live GPU objects still owned by the arena.
    ///
    /// Deferred deletions are not counted: they have already left the arena and
    /// only wait for [`Resources::flush_deletions`].
    pub fn live_handles(&self) -> usize {
        self.textures.len() + self.programs.len() + self.targets.len()
    }

    /// Schedule every live object for deletion and flush it immediately.
    ///
    /// This is the teardown counterpart to [`Resources::flush_deletions`]: call
    /// it while the GL context is still current (for example just before the
    /// window/context is destroyed) so nothing is left to the driver.
    ///
    /// Returns a [`Teardown`] token. It is `#[must_use]`, so the caller has to
    /// keep the proof of teardown in scope instead of dropping it implicitly.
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
        Teardown::released()
    }
}
