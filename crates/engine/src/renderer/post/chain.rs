//! The multi-pass bloom, blur and composite chain.

use glow::HasContext;

use crate::resources::{FilterMode, RenderTarget, Resources, Shader, Texture2D};

use super::settings::{PostEffect, PostSettings};
use super::shaders::{
    level_size, BLUR_FRAGMENT_SHADER_SRC, BRIGHT_PASS_FRAGMENT_SHADER_SRC,
    COMPOSITE_FRAGMENT_SHADER_SRC, POST_VERTEX_SHADER_SRC,
};
use crate::renderer::batch::extend_f32_bytes;

/// Number of bloom mip levels: each level is one resolution step below the
/// previous one (half, quarter, ... of the scene target).
pub const BLOOM_LEVELS: usize = 2;

/// One bloom mip: the bright-pass target plus the two blur ping-pong targets.
struct BloomLevel {
    bright: RenderTarget,
    ping: RenderTarget,
    pong: RenderTarget,
    width: u32,
    height: u32,
}

impl BloomLevel {
    /// Schedule every target of this level for deletion.
    fn release(self, resources: &mut Resources) {
        resources.remove_render_target(self.bright);
        resources.remove_render_target(self.ping);
        resources.remove_render_target(self.pong);
    }
}

struct BrightProgram {
    shader: Shader,
    u_texture: Option<glow::UniformLocation>,
    u_threshold: Option<glow::UniformLocation>,
}

struct BlurProgram {
    shader: Shader,
    u_texture: Option<glow::UniformLocation>,
    u_texel: Option<glow::UniformLocation>,
    u_direction: Option<glow::UniformLocation>,
}

struct CompositeProgram {
    shader: Shader,
    u_scene: Option<glow::UniformLocation>,
    u_bloom0: Option<glow::UniformLocation>,
    u_bloom1: Option<glow::UniformLocation>,
    u_bloom_strength: Option<glow::UniformLocation>,
    u_exposure: Option<glow::UniformLocation>,
    u_grade: Option<glow::UniformLocation>,
    u_saturation: Option<glow::UniformLocation>,
    u_contrast: Option<glow::UniformLocation>,
    u_vignette: Option<glow::UniformLocation>,
    u_screen: Option<glow::UniformLocation>,
    u_effect: Option<glow::UniformLocation>,
    u_tint: Option<glow::UniformLocation>,
    u_palette_from: Option<glow::UniformLocation>,
    u_palette_to: Option<glow::UniformLocation>,
    u_strength: Option<glow::UniformLocation>,
}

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

/// Create the bright-pass program and cache its uniform locations.
fn create_bright_program(
    gl: &glow::Context,
    resources: &mut Resources,
) -> Result<BrightProgram, String> {
    let shader =
        resources.create_program(gl, POST_VERTEX_SHADER_SRC, BRIGHT_PASS_FRAGMENT_SHADER_SRC)?;
    let program = resources
        .get_program(shader)
        .ok_or("bright program vanished right after creation")?;
    let (u_texture, u_threshold) = unsafe {
        (
            gl.get_uniform_location(program, "u_texture"),
            gl.get_uniform_location(program, "u_threshold"),
        )
    };
    Ok(BrightProgram {
        shader,
        u_texture,
        u_threshold,
    })
}

/// Create the separable blur program and cache its uniform locations.
fn create_blur_program(
    gl: &glow::Context,
    resources: &mut Resources,
) -> Result<BlurProgram, String> {
    let shader = resources.create_program(gl, POST_VERTEX_SHADER_SRC, BLUR_FRAGMENT_SHADER_SRC)?;
    let program = resources
        .get_program(shader)
        .ok_or("blur program vanished right after creation")?;
    let (u_texture, u_texel, u_direction) = unsafe {
        (
            gl.get_uniform_location(program, "u_texture"),
            gl.get_uniform_location(program, "u_texel"),
            gl.get_uniform_location(program, "u_direction"),
        )
    };
    Ok(BlurProgram {
        shader,
        u_texture,
        u_texel,
        u_direction,
    })
}

/// Create the composite program and cache its uniform locations.
fn create_composite_program(
    gl: &glow::Context,
    resources: &mut Resources,
) -> Result<CompositeProgram, String> {
    let shader =
        resources.create_program(gl, POST_VERTEX_SHADER_SRC, COMPOSITE_FRAGMENT_SHADER_SRC)?;
    let program = resources
        .get_program(shader)
        .ok_or("composite program vanished right after creation")?;
    let (
        u_scene,
        u_bloom0,
        u_bloom1,
        u_bloom_strength,
        u_exposure,
        u_grade,
        u_saturation,
        u_contrast,
        u_vignette,
        u_screen,
        u_effect,
        u_tint,
        u_palette_from,
        u_palette_to,
        u_strength,
    ) = unsafe {
        (
            gl.get_uniform_location(program, "u_scene"),
            gl.get_uniform_location(program, "u_bloom0"),
            gl.get_uniform_location(program, "u_bloom1"),
            gl.get_uniform_location(program, "u_bloom_strength"),
            gl.get_uniform_location(program, "u_exposure"),
            gl.get_uniform_location(program, "u_grade"),
            gl.get_uniform_location(program, "u_saturation"),
            gl.get_uniform_location(program, "u_contrast"),
            gl.get_uniform_location(program, "u_vignette"),
            gl.get_uniform_location(program, "u_screen"),
            gl.get_uniform_location(program, "u_effect"),
            gl.get_uniform_location(program, "u_tint"),
            gl.get_uniform_location(program, "u_palette_from"),
            gl.get_uniform_location(program, "u_palette_to"),
            gl.get_uniform_location(program, "u_strength"),
        )
    };
    Ok(CompositeProgram {
        shader,
        u_scene,
        u_bloom0,
        u_bloom1,
        u_bloom_strength,
        u_exposure,
        u_grade,
        u_saturation,
        u_contrast,
        u_vignette,
        u_screen,
        u_effect,
        u_tint,
        u_palette_from,
        u_palette_to,
        u_strength,
    })
}

/// Create the three targets of one bloom level, rolling back on failure.
fn create_level(
    gl: &glow::Context,
    resources: &mut Resources,
    width: u32,
    height: u32,
) -> Result<BloomLevel, String> {
    let bright = resources.create_render_target(gl, width, height, FilterMode::Linear)?;
    let ping = match resources.create_render_target(gl, width, height, FilterMode::Linear) {
        Ok(target) => target,
        Err(error) => {
            resources.remove_render_target(bright);
            return Err(error);
        }
    };
    let pong = match resources.create_render_target(gl, width, height, FilterMode::Linear) {
        Ok(target) => target,
        Err(error) => {
            resources.remove_render_target(ping);
            resources.remove_render_target(bright);
            return Err(error);
        }
    };
    Ok(BloomLevel {
        bright,
        ping,
        pong,
        width,
        height,
    })
}

/// Allocate the scene target and every bloom level, rolling back on failure.
fn allocate_targets(
    gl: &glow::Context,
    resources: &mut Resources,
    width: u32,
    height: u32,
) -> Result<(RenderTarget, Vec<BloomLevel>), String> {
    let scene = resources.create_render_target(gl, width, height, FilterMode::Linear)?;
    let mut levels = Vec::with_capacity(BLOOM_LEVELS);
    for index in 0..BLOOM_LEVELS {
        let (level_w, level_h) = level_size(width, height, index);
        match create_level(gl, resources, level_w, level_h) {
            Ok(level) => levels.push(level),
            Err(error) => {
                for level in levels.drain(..) {
                    level.release(resources);
                }
                resources.remove_render_target(scene);
                return Err(error);
            }
        }
    }
    Ok((scene, levels))
}

impl PostProcess {
    /// Create the chain programs, every render target and the full-screen
    /// triangle. Zero dimensions are clamped to 1.
    pub fn new(
        gl: &glow::Context,
        resources: &mut Resources,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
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
            .ok_or("scene target vanished right after creation")?;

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

    /// Run the whole chain and resolve the final image to the default
    /// framebuffer at `screen` size.
    pub fn end_and_apply(
        &mut self,
        gl: &glow::Context,
        resources: &Resources,
        screen_w: u32,
        screen_h: u32,
    ) {
        let Some(scene) = resources.get_render_target(self.scene) else {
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
    pub fn end_and_apply_texture(
        &mut self,
        gl: &glow::Context,
        resources: &Resources,
        scene_texture: Texture2D,
        screen_w: u32,
        screen_h: u32,
    ) {
        let Some(scene_texture) = resources.get_texture(scene_texture) else {
            return;
        };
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
                settings.bloom_threshold,
            );
            self.run_blur(gl, resources, bright_texture, level.ping, level, [1.0, 0.0]);
            self.run_blur(gl, resources, ping_texture, level.pong, level, [0.0, 1.0]);
        }

        let Some(bloom0) = self
            .levels
            .first()
            .and_then(|level| resources.get_render_target(level.pong))
            .and_then(|target| resources.get_texture(target.texture))
        else {
            return;
        };
        let Some(bloom1) = self
            .levels
            .get(1)
            .and_then(|level| resources.get_render_target(level.pong))
            .and_then(|target| resources.get_texture(target.texture))
        else {
            return;
        };

        self.run_composite(
            gl,
            resources,
            scene_texture,
            bloom0,
            bloom1,
            (screen_w.max(1), screen_h.max(1)),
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
    fn run_composite(
        &self,
        gl: &glow::Context,
        resources: &Resources,
        scene: glow::Texture,
        bloom0: glow::Texture,
        bloom1: glow::Texture,
        screen: (u32, u32),
    ) {
        let Some(program) = resources.get_program(self.composite.shader) else {
            return;
        };
        let settings = self.settings.sanitized();
        let (tint, palette_from, palette_to, strength) = match self.effect {
            PostEffect::None => ([1.0; 4], [0.0; 3], [0.0; 3], 0.0),
            PostEffect::Tint(color) => (color, [0.0; 3], [0.0; 3], 0.0),
            PostEffect::Vignette { strength } => ([1.0; 4], [0.0; 3], [0.0; 3], strength),
            PostEffect::PaletteSwap { from, to } => ([1.0; 4], from, to, 1.0),
        };

        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.viewport(0, 0, screen.0 as i32, screen.1 as i32);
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
                settings.bloom_strength,
            );
            gl.uniform_1_f32(self.composite.u_exposure.as_ref(), settings.exposure);
            gl.uniform_3_f32(
                self.composite.u_grade.as_ref(),
                settings.grade[0],
                settings.grade[1],
                settings.grade[2],
            );
            gl.uniform_1_f32(self.composite.u_saturation.as_ref(), settings.saturation);
            gl.uniform_1_f32(self.composite.u_contrast.as_ref(), settings.contrast);
            gl.uniform_1_f32(self.composite.u_vignette.as_ref(), settings.vignette);
            gl.uniform_2_f32(
                self.composite.u_screen.as_ref(),
                screen.0 as f32,
                screen.1 as f32,
            );
            gl.uniform_1_i32(self.composite.u_effect.as_ref(), self.effect.code());
            gl.uniform_4_f32(
                self.composite.u_tint.as_ref(),
                tint[0],
                tint[1],
                tint[2],
                tint[3],
            );
            gl.uniform_3_f32(
                self.composite.u_palette_from.as_ref(),
                palette_from[0],
                palette_from[1],
                palette_from[2],
            );
            gl.uniform_3_f32(
                self.composite.u_palette_to.as_ref(),
                palette_to[0],
                palette_to[1],
                palette_to[2],
            );
            gl.uniform_1_f32(self.composite.u_strength.as_ref(), strength);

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
