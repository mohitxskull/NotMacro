//! Light target allocation, resize and texture accessors.

use crate::context::GlContext;
use crate::error::EngineError;
use crate::resources::{FilterMode, RenderTarget, RenderTargetFormat, Resources, Texture2D};

use super::LightMap;

/// Create a target and resolve its framebuffer, rolling back on failure.
pub(super) fn create_target(
    gl: &glow::Context,
    resources: &mut Resources,
    width: u32,
    height: u32,
    format: RenderTargetFormat,
) -> Result<(RenderTarget, glow::Framebuffer), EngineError> {
    let target =
        resources.create_render_target_format(gl, width, height, FilterMode::Linear, format)?;
    match resources
        .get_render_target(target)
        .map(|object| object.framebuffer)
    {
        Some(framebuffer) => Ok((target, framebuffer)),
        None => {
            resources.remove_render_target(target);
            Err(EngineError::message(
                "light target vanished right after creation",
            ))
        }
    }
}

/// Create the light-accumulation target in 16-bit float so additive light can
/// exceed `1.0`, falling back to RGBA8 when the driver cannot render to
/// half-float colour buffers.
pub(super) fn create_light_target(
    gl: &glow::Context,
    resources: &mut Resources,
    width: u32,
    height: u32,
) -> Result<(RenderTarget, glow::Framebuffer), EngineError> {
    create_target(gl, resources, width, height, RenderTargetFormat::Rgba16F)
        .or_else(|_| create_target(gl, resources, width, height, RenderTargetFormat::Rgba8))
}

impl LightMap {
    /// Reallocate both targets to `width` x `height` pixels.
    ///
    /// No-op when the size is unchanged. The new targets are allocated in full
    /// before the old ones are released, so a failure keeps the previous map.
    pub fn resize(
        &mut self,
        gl: &GlContext<'_>,
        resources: &mut Resources,
        width: u32,
        height: u32,
    ) {
        let gl = gl.glow();
        let width = width.max(1);
        let height = height.max(1);
        if (width, height) == (self.width, self.height) {
            return;
        }

        let Ok((target, framebuffer)) = create_light_target(gl, resources, width, height) else {
            return;
        };
        let Ok((lit, lit_framebuffer)) =
            create_target(gl, resources, width, height, RenderTargetFormat::Rgba8)
        else {
            resources.remove_render_target(target);
            return;
        };

        resources.remove_render_target(self.target);
        resources.remove_render_target(self.lit);
        self.target = target;
        self.framebuffer = framebuffer;
        self.lit = lit;
        self.lit_framebuffer = lit_framebuffer;
        self.width = width;
        self.height = height;
    }

    /// Light map target size in pixels.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The accumulated light texture, if still alive.
    pub fn texture(&self, resources: &Resources) -> Option<Texture2D> {
        resources
            .get_render_target(self.target)
            .map(|target| target.texture)
    }

    /// The lit output texture produced by the last [`LightMap::apply`].
    pub fn lit_texture(&self, resources: &Resources) -> Option<Texture2D> {
        resources
            .get_render_target(self.lit)
            .map(|target| target.texture)
    }
}
