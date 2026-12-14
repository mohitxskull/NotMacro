//! The multi-pass bloom, blur and composite chain.

use glow::HasContext;

use crate::error::EngineError;
use crate::renderer::batch::extend_f32_bytes;
use crate::resources::{RenderTarget, Resources, Texture2D};

use super::settings::{PostEffect, PostSettings};

mod passes;
mod programs;
mod target;

pub use target::BLOOM_LEVELS;

use self::programs::{
    create_blur_program, create_bright_program, create_composite_program, BlurProgram,
    BrightProgram, CompositeProgram,
};
use self::target::{allocate_targets, BloomLevel};

/// Owns the render targets, the three chain programs and the full-screen
/// triangle shared by every pass.
pub struct PostProcess {
    scene: RenderTarget,
    scene_framebuffer: glow::Framebuffer,
    levels: Vec<BloomLevel>,
    bright: BrightProgram,
    blur: BlurProgram,
    composite: CompositeProgram,
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    effect: PostEffect,
    settings: PostSettings,
    time: f32,
    width: u32,
    height: u32,
}

impl PostProcess {
    /// Create the chain programs, every render target and the full-screen
    /// triangle. Zero dimensions are clamped to 1.
    pub fn new(
        gl: &glow::Context,
        resources: &mut Resources,
        width: u32,
        height: u32,
    ) -> Result<Self, EngineError> {
        let width = width.max(1);
        let height = height.max(1);

        let bright = create_bright_program(gl, resources)?;
        let blur = match create_blur_program(gl, resources) {
            Ok(program) => program,
            Err(error) => {
                resources.remove_program(bright.shader);
                return Err(error);
            }
        };
        let composite = match create_composite_program(gl, resources) {
            Ok(program) => program,
            Err(error) => {
                resources.remove_program(bright.shader);
                resources.remove_program(blur.shader);
                return Err(error);
            }
        };

        let (scene, levels) = match allocate_targets(gl, resources, width, height) {
            Ok(targets) => targets,
            Err(error) => {
                resources.remove_program(bright.shader);
                resources.remove_program(blur.shader);
                resources.remove_program(composite.shader);
                return Err(error);
            }
        };
        let scene_framebuffer = resources
            .get_render_target(scene)
            .map(|target| target.framebuffer)
            .ok_or_else(|| EngineError::message("scene target vanished right after creation"))?;

        // Full-screen triangle: (-1,-1), (3,-1), (-1,3).
        let vertices: [f32; 6] = [-1.0, -1.0, 3.0, -1.0, -1.0, 3.0];
        let (vao, vbo) = unsafe {
            let vao = gl.create_vertex_array()?;
            gl.bind_vertex_array(Some(vao));

            let vbo = gl.create_buffer()?;
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            let mut vertex_bytes = Vec::new();
            extend_f32_bytes(&mut vertex_bytes, &vertices);
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &vertex_bytes, glow::STATIC_DRAW);
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, 8, 0);

            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            (vao, vbo)
        };

        Ok(Self {
            scene,
            scene_framebuffer,
            levels,
            bright,
            blur,
            composite,
            vao,
            vbo,
            effect: PostEffect::None,
            settings: PostSettings::default(),
            time: 0.0,
            width,
            height,
        })
    }

    /// Reallocate every render target to `width` x `height` pixels.
    ///
    /// No-op when the size is unchanged. Allocation is attempted in full
    /// before the old targets are released, so a failure keeps the previous
    /// (still usable) chain alive.
    pub fn resize(
        &mut self,
        gl: &glow::Context,
        resources: &mut Resources,
        width: u32,
        height: u32,
    ) {
        let width = width.max(1);
        let height = height.max(1);
        if (width, height) == (self.width, self.height) {
            return;
        }

        let Ok((scene, levels)) = allocate_targets(gl, resources, width, height) else {
            return;
        };
        let Some(scene_framebuffer) = resources
            .get_render_target(scene)
            .map(|target| target.framebuffer)
        else {
            resources.remove_render_target(scene);
            for level in levels {
                level.release(resources);
            }
            return;
        };

        resources.remove_render_target(self.scene);
        for level in self.levels.drain(..) {
            level.release(resources);
        }
        self.scene = scene;
        self.scene_framebuffer = scene_framebuffer;
        self.levels = levels;
        self.width = width;
        self.height = height;
    }

    /// Bind the off-screen scene framebuffer, set its viewport and clear it.
    /// Draw the scene between this call and [`PostProcess::end_and_apply`].
    ///
    /// The target persists between frames, so it is cleared to transparent
    /// black: uncovered pixels stay transparent and the composite blends them
    /// over whatever the default framebuffer already holds.
    pub fn begin(&mut self, gl: &glow::Context) {
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.scene_framebuffer));
            gl.viewport(0, 0, self.width as i32, self.height as i32);
            gl.clear_color(0.0, 0.0, 0.0, 0.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
        }
    }

    /// Replace the chain parameters. Values are clamped by
    /// [`PostSettings::sanitized`].
    pub fn set_settings(&mut self, settings: PostSettings) {
        self.settings = settings.sanitized();
    }

    /// The current (already sanitized) chain parameters.
    pub fn settings(&self) -> PostSettings {
        self.settings
    }

    /// Select the legacy overlay applied on top of the composite.
    pub fn set_effect(&mut self, effect: PostEffect) {
        self.effect = effect;
    }

    /// The currently selected legacy overlay.
    pub fn effect(&self) -> PostEffect {
        self.effect
    }

    /// Supply a time value (seconds or ticks, caller's choice). Kept for API
    /// compatibility; the built-in chain is static.
    pub fn set_time(&mut self, time: f32) {
        self.time = time;
    }

    /// The last value supplied to [`PostProcess::set_time`].
    pub fn time(&self) -> f32 {
        self.time
    }

    /// Off-screen scene target size in pixels.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The colour texture of the off-screen scene target, if still alive.
    pub fn texture(&self, resources: &Resources) -> Option<Texture2D> {
        resources
            .get_render_target(self.scene)
            .map(|target| target.texture)
    }

    /// Release every GPU object owned by the chain.
    ///
    /// The programs and render targets are removed from `resources`, so their
    /// deletion happens on the next [`Resources::flush_deletions`]. The GL
    /// context must be current.
    pub fn destroy(self, gl: &glow::Context, resources: &mut Resources) {
        unsafe {
            gl.delete_vertex_array(self.vao);
            gl.delete_buffer(self.vbo);
        }
        resources.remove_program(self.bright.shader);
        resources.remove_program(self.blur.shader);
        resources.remove_program(self.composite.shader);
        resources.remove_render_target(self.scene);
        for level in self.levels {
            level.release(resources);
        }
    }
}
