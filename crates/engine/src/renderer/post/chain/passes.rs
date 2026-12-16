//! The bright-pass, separable blur and composite passes.

use glow::HasContext;

use crate::context::GlContext;
use crate::renderer::gl_state::SavedGlState;
use crate::resources::{RenderTarget, Resources, Texture2D};

use super::target::BloomLevel;
use super::PostProcess;

impl PostProcess {
    /// Run the whole chain and resolve the final image to the default
    /// framebuffer at `screen` size.
    pub fn end_and_apply(
        &mut self,
        gl: &GlContext<'_>,
        resources: &Resources,
        screen_w: u32,
        screen_h: u32,
    ) {
        let Some(scene) = resources.get_render_target(self.scene) else {
            // The documented postcondition still holds when the chain cannot
            // run: leave the presentation target bound.
            bind_screen(gl.glow(), screen_w, screen_h);
            return;
        };
        self.end_and_apply_texture(gl, resources, scene.texture, screen_w, screen_h);
    }

    /// Like [`PostProcess::end_and_apply`], but composites `scene_texture`
    /// instead of the chain's own scene target.
    ///
    /// This lets a presentation pass (for example a light map multiply) write
    /// a modified scene to another target and still run the bloom/composite
    /// chain over it. `scene_texture` must have the same size as the chain.
    ///
    /// The composite is an opaque full-viewport write: blending is disabled
    /// for the whole chain so the result cannot depend on (or be clipped by)
    /// whatever blend state a previous pass left. The caller's blend state is
    /// restored afterwards; the default framebuffer and the screen viewport
    /// are left bound, ready for presentation.
    pub fn end_and_apply_texture(
        &mut self,
        gl: &GlContext<'_>,
        resources: &Resources,
        scene_texture: Texture2D,
        screen_w: u32,
        screen_h: u32,
    ) {
        let Some(scene_texture) = resources.get_texture(scene_texture) else {
            bind_screen(gl.glow(), screen_w, screen_h);
            return;
        };
        let gl = gl.glow();
        let saved = unsafe { SavedGlState::capture(gl) };
        unsafe { gl.disable(glow::BLEND) };
        self.run_chain(
            gl,
            resources,
            scene_texture,
            screen_w.max(1),
            screen_h.max(1),
        );
        unsafe { saved.restore_blend(gl) };
    }

    /// Bloom and composite. GL state is owned by the caller.
    fn run_chain(
        &mut self,
        gl: &glow::Context,
        resources: &Resources,
        scene_texture: glow::Texture,
        screen_w: u32,
        screen_h: u32,
    ) {
        let settings = self.settings;

        for level in &self.levels {
            let Some(bright_texture) = resources
                .get_render_target(level.bright)
                .and_then(|target| resources.get_texture(target.texture))
            else {
                continue;
            };
            let Some(ping_texture) = resources
                .get_render_target(level.ping)
                .and_then(|target| resources.get_texture(target.texture))
            else {
                continue;
            };

            self.run_bright(
                gl,
                resources,
                scene_texture,
                level,
                settings.bloom_threshold(),
            );
            self.run_blur(gl, resources, bright_texture, level.ping, level, [1.0, 0.0]);
            self.run_blur(gl, resources, ping_texture, level.pong, level, [0.0, 1.0]);
        }

        let bloom0 = self
            .levels
            .first()
            .and_then(|level| resources.get_render_target(level.pong))
            .and_then(|target| resources.get_texture(target.texture));
        let bloom1 = self
            .levels
            .get(1)
            .and_then(|level| resources.get_render_target(level.pong))
            .and_then(|target| resources.get_texture(target.texture));

        // Degrade instead of aborting the frame: a missing bloom level must
        // still present the scene, and a single level is reused for both
        // weights so the bloom simply loses its second octave.
        let (bloom0, bloom1, bloom_scale) = match (bloom0, bloom1) {
            (Some(first), Some(second)) => (first, second, 1.0),
            (Some(only), None) | (None, Some(only)) => (only, only, 1.0),
            (None, None) => (scene_texture, scene_texture, 0.0),
        };

        self.run_composite(
            gl,
            resources,
            scene_texture,
            bloom0,
            bloom1,
            (screen_w, screen_h),
            bloom_scale,
        );
    }

    /// Bright-pass `source` into `level.bright`.
    fn run_bright(
        &self,
        gl: &glow::Context,
        resources: &Resources,
        source: glow::Texture,
        level: &BloomLevel,
        threshold: f32,
    ) {
        let Some(program) = resources.get_program(self.bright.shader) else {
            return;
        };
        let Some(framebuffer) = resources
            .get_render_target(level.bright)
            .map(|target| target.framebuffer)
        else {
            return;
        };
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            gl.viewport(0, 0, level.width as i32, level.height as i32);
            gl.use_program(Some(program));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(source));
            gl.uniform_1_i32(self.bright.u_texture.as_ref(), 0);
            gl.uniform_1_f32(self.bright.u_threshold.as_ref(), threshold);
            self.draw_triangle(gl);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.use_program(None);
        }
    }

    /// One separable blur pass from `source` into `destination`.
    fn run_blur(
        &self,
        gl: &glow::Context,
        resources: &Resources,
        source: glow::Texture,
        destination: RenderTarget,
        level: &BloomLevel,
        direction: [f32; 2],
    ) {
        let Some(program) = resources.get_program(self.blur.shader) else {
            return;
        };
        let Some(framebuffer) = resources
            .get_render_target(destination)
            .map(|target| target.framebuffer)
        else {
            return;
        };
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            gl.viewport(0, 0, level.width as i32, level.height as i32);
            gl.use_program(Some(program));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(source));
            gl.uniform_1_i32(self.blur.u_texture.as_ref(), 0);
            gl.uniform_2_f32(
                self.blur.u_texel.as_ref(),
                1.0 / level.width as f32,
                1.0 / level.height as f32,
            );
            gl.uniform_2_f32(self.blur.u_direction.as_ref(), direction[0], direction[1]);
            self.draw_triangle(gl);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.use_program(None);
        }
    }

    /// Composite the scene and both bloom levels to the default framebuffer.
    #[allow(clippy::too_many_arguments)]
    fn run_composite(
        &self,
        gl: &glow::Context,
        resources: &Resources,
        scene: glow::Texture,
        bloom0: glow::Texture,
        bloom1: glow::Texture,
        screen: (u32, u32),
        bloom_scale: f32,
    ) {
        let settings = self.settings.sanitized();

        // Establish the presentation target before any early return: callers
        // rely on the default framebuffer and screen viewport being bound
        // after the chain, even if the composite program is unavailable.
        bind_screen(gl, screen.0, screen.1);
        let Some(program) = resources.get_program(self.composite.shader) else {
            return;
        };

        unsafe {
            gl.use_program(Some(program));

            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(scene));
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(bloom0));
            gl.active_texture(glow::TEXTURE2);
            gl.bind_texture(glow::TEXTURE_2D, Some(bloom1));

            gl.uniform_1_i32(self.composite.u_scene.as_ref(), 0);
            gl.uniform_1_i32(self.composite.u_bloom0.as_ref(), 1);
            gl.uniform_1_i32(self.composite.u_bloom1.as_ref(), 2);
            gl.uniform_1_f32(
                self.composite.u_bloom_strength.as_ref(),
                settings.bloom_strength() * bloom_scale,
            );
            gl.uniform_1_f32(self.composite.u_exposure.as_ref(), settings.exposure());
            gl.uniform_3_f32(
                self.composite.u_grade.as_ref(),
                settings.grade()[0],
                settings.grade()[1],
                settings.grade()[2],
            );
            gl.uniform_1_f32(self.composite.u_saturation.as_ref(), settings.saturation());
            gl.uniform_1_f32(self.composite.u_contrast.as_ref(), settings.contrast());
            gl.uniform_1_f32(self.composite.u_vignette.as_ref(), settings.vignette());
            gl.uniform_2_f32(
                self.composite.u_screen.as_ref(),
                screen.0 as f32,
                screen.1 as f32,
            );
            self.draw_triangle(gl);

            gl.active_texture(glow::TEXTURE2);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.use_program(None);
        }
    }

    /// Draw the shared full-screen triangle.
    ///
    /// # Safety
    ///
    /// A program and the full-screen VAO must be bound, and the GL context
    /// must be current on this thread.
    unsafe fn draw_triangle(&self, gl: &glow::Context) {
        unsafe {
            gl.bind_vertex_array(Some(self.vao));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.bind_vertex_array(None);
        }
    }
}

/// Bind the default framebuffer and set the screen viewport (at least 1 px).
fn bind_screen(gl: &glow::Context, screen_w: u32, screen_h: u32) {
    unsafe {
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        gl.viewport(0, 0, screen_w.max(1) as i32, screen_h.max(1) as i32);
    }
}
