//! The `PostProcess` chain object: render targets, programs and passes.

use std::marker::PhantomData;

use glow::HasContext;

use crate::context::GlContext;
use crate::error::EngineError;
use crate::renderer::batch::extend_f32_bytes;
use crate::resources::{RenderTarget, Resources, Texture2D};

use super::super::settings::PostSettings;
use super::programs::{
    create_blur_program, create_bright_program, create_composite_program, BlurProgram,
    BrightProgram, CompositeProgram,
};
use super::target::{allocate_targets, BloomLevel};

/// Owns the render targets, the three chain programs and the full-screen
/// triangle shared by every pass.
pub struct PostProcess {
    pub(super) scene: RenderTarget,
    pub(super) scene_framebuffer: glow::Framebuffer,
    pub(super) levels: Vec<BloomLevel>,
    pub(super) bright: BrightProgram,
    pub(super) blur: BlurProgram,
    pub(super) composite: CompositeProgram,
    pub(super) vao: glow::VertexArray,
    pub(super) vbo: glow::Buffer,
    pub(super) settings: PostSettings,
    pub(super) width: u32,
    pub(super) height: u32,
    /// Pins the chain (which owns GL names) to the GL thread.
    _gl_thread: PhantomData<*mut ()>,
}

impl PostProcess {
    /// Create the chain programs, every render target and the full-screen
    /// triangle. Zero dimensions are clamped to 1.
    pub fn new(
        gl: &GlContext<'_>,
        resources: &mut Resources,
        width: u32,
        height: u32,
    ) -> Result<Self, EngineError> {
        let gl = gl.glow();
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
        let Some(scene_framebuffer) = resources
            .get_render_target(scene)
            .map(|target| target.framebuffer)
        else {
            // Release everything allocated above before reporting the error;
            // nothing owns it yet, so returning would leak it.
            resources.remove_render_target(scene);
            for level in levels {
                level.release(resources);
            }
            resources.remove_program(bright.shader);
            resources.remove_program(blur.shader);
            resources.remove_program(composite.shader);
            return Err(EngineError::message(
                "scene target vanished right after creation",
            ));
        };

        // Full-screen triangle: (-1,-1), (3,-1), (-1,3).
        let vertices: [f32; 6] = [-1.0, -1.0, 3.0, -1.0, -1.0, 3.0];
        // Built in a fallible closure so a GL failure can be cleaned up: the
        // constructor owns the targets and programs above, so returning
        // through `?` would strand them.
        let quad: Result<(glow::VertexArray, glow::Buffer), EngineError> = unsafe {
            (|| {
                let vao = gl.create_vertex_array()?;
                gl.bind_vertex_array(Some(vao));

                let vbo = match gl.create_buffer() {
                    Ok(vbo) => vbo,
                    Err(error) => {
                        gl.delete_vertex_array(vao);
                        return Err(error.into());
                    }
                };
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
                let mut vertex_bytes = Vec::new();
                extend_f32_bytes(&mut vertex_bytes, &vertices);
                gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &vertex_bytes, glow::STATIC_DRAW);
                gl.enable_vertex_attrib_array(0);
                gl.vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, 8, 0);

                gl.bind_vertex_array(None);
                gl.bind_buffer(glow::ARRAY_BUFFER, None);
                Ok((vao, vbo))
            })()
        };
        let (vao, vbo) = match quad {
            Ok(pair) => pair,
            Err(error) => {
                resources.remove_render_target(scene);
                for level in &levels {
                    level.release(resources);
                }
                resources.remove_program(bright.shader);
                resources.remove_program(blur.shader);
                resources.remove_program(composite.shader);
                return Err(error);
            }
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
            settings: PostSettings::default(),
            width,
            height,
            _gl_thread: PhantomData,
        })
    }

    /// Reallocate every render target to `width` x `height` pixels.
    ///
    /// No-op when the size is unchanged. Allocation is attempted in full
    /// before the old targets are released, so a failure keeps the previous
    /// (still usable) chain alive.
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
    /// black. The resolve is **opaque**: the composite replaces every pixel of
    /// the default framebuffer (blending is disabled for the chain and the
    /// shader writes alpha `1.0`), so anything that should sit behind the
    /// scene must be drawn into the scene target, not the default framebuffer.
    /// The opaque resolve is what lets the bloom extend past the scene's own
    /// alpha coverage.
    pub fn begin(&mut self, gl: &GlContext<'_>) {
        let gl = gl.glow();
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.scene_framebuffer));
            gl.viewport(0, 0, self.width as i32, self.height as i32);
            // Clears without mutating the caller's clear colour.
            gl.clear_buffer_f32_slice(glow::COLOR, 0, &[0.0, 0.0, 0.0, 0.0]);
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
    pub fn destroy(self, gl: &GlContext<'_>, resources: &mut Resources) {
        let gl = gl.glow();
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
