//! Presentation-only 2D light map.
//!
//! The light map is an off-screen colour target the size of the window. It is
//! cleared to an ambient colour and then accumulated additively with radial
//! [`PointLight`]s. [`LightMap::apply`] multiplies the rendered scene by the
//! accumulated light and writes the result to a second target, which the post
//! chain can composite as usual.
//!
//! # Coordinate space
//!
//! [`PointLight::position`] and [`PointLight::radius`] are in **world pixels**,
//! the same Y-down space the 2D renderer and [`super::Camera2D`] use. The light
//! pass transforms a world-space quad through the camera's view-projection, so
//! lights pan and zoom with the world exactly like sprites do.
//!
//! # Determinism
//!
//! Lighting is purely presentational: it never feeds back into the simulation,
//! so it cannot affect game state or the state checksum. The accumulated light
//! is a plain sum, which is commutative: the order lights are submitted in does
//! not change the result.
//!
//! Everything here is explicit state: no globals, no static mutables. The
//! `unsafe` GL calls are confined to this module's methods, whose contracts
//! (current context on the calling thread) mirror [`crate::resources`].
//!
//! # Layout
//!
//! - `shaders`: embedded GLSL sources for the light and apply passes.
//! - `falloff`: [`PointLight`], [`attenuation`] and the accumulation maths.
//! - `tests`: headless coverage of the falloff and accumulation.

mod falloff;
mod shaders;

#[cfg(test)]
mod tests;

use glam::Mat4;
use glow::HasContext;

use crate::resources::{FilterMode, RenderTarget, Resources, Shader, Texture2D};

use self::falloff::finite_non_negative;
use super::batch::extend_f32_bytes;

pub use falloff::{
    attenuation, clamp_ambient, light_contribution, sample_lights, PointLight, MAX_LIGHT,
};
pub use shaders::{
    APPLY_FRAGMENT_SHADER_SRC, APPLY_VERTEX_SHADER_SRC, LIGHT_FRAGMENT_SHADER_SRC,
    LIGHT_VERTEX_SHADER_SRC,
};

struct LightProgram {
    shader: Shader,
    u_view_proj: Option<glow::UniformLocation>,
    u_center: Option<glow::UniformLocation>,
    u_radius: Option<glow::UniformLocation>,
    u_color: Option<glow::UniformLocation>,
    u_intensity: Option<glow::UniformLocation>,
}

struct ApplyProgram {
    shader: Shader,
    u_scene: Option<glow::UniformLocation>,
    u_light: Option<glow::UniformLocation>,
}

/// Owns the light target, the lit output target, the two programs and the
/// shared quad used by both passes.
pub struct LightMap {
    target: RenderTarget,
    framebuffer: glow::Framebuffer,
    lit: RenderTarget,
    lit_framebuffer: glow::Framebuffer,
    light: LightProgram,
    apply: ApplyProgram,
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    width: u32,
    height: u32,
    ambient: [f32; 3],
    enabled: bool,
}

fn create_light_program(
    gl: &glow::Context,
    resources: &mut Resources,
) -> Result<LightProgram, String> {
    let shader =
        resources.create_program(gl, LIGHT_VERTEX_SHADER_SRC, LIGHT_FRAGMENT_SHADER_SRC)?;
    let program = resources
        .get_program(shader)
        .ok_or("light program vanished right after creation")?;
    let (u_view_proj, u_center, u_radius, u_color, u_intensity) = unsafe {
        (
            gl.get_uniform_location(program, "u_view_proj"),
            gl.get_uniform_location(program, "u_center"),
            gl.get_uniform_location(program, "u_radius"),
            gl.get_uniform_location(program, "u_color"),
            gl.get_uniform_location(program, "u_intensity"),
        )
    };
    Ok(LightProgram {
        shader,
        u_view_proj,
        u_center,
        u_radius,
        u_color,
        u_intensity,
    })
}

fn create_apply_program(
    gl: &glow::Context,
    resources: &mut Resources,
) -> Result<ApplyProgram, String> {
    let shader =
        resources.create_program(gl, APPLY_VERTEX_SHADER_SRC, APPLY_FRAGMENT_SHADER_SRC)?;
    let program = resources
        .get_program(shader)
        .ok_or("apply program vanished right after creation")?;
    let (u_scene, u_light) = unsafe {
        (
            gl.get_uniform_location(program, "u_scene"),
            gl.get_uniform_location(program, "u_light"),
        )
    };
    Ok(ApplyProgram {
        shader,
        u_scene,
        u_light,
    })
}

/// Create a target and resolve its framebuffer, rolling back on failure.
fn create_target(
    gl: &glow::Context,
    resources: &mut Resources,
    width: u32,
    height: u32,
) -> Result<(RenderTarget, glow::Framebuffer), String> {
    let target = resources.create_render_target(gl, width, height, FilterMode::Linear)?;
    match resources
        .get_render_target(target)
        .map(|object| object.framebuffer)
    {
        Some(framebuffer) => Ok((target, framebuffer)),
        None => {
            resources.remove_render_target(target);
            Err("light target vanished right after creation".to_string())
        }
    }
}

impl LightMap {
    /// Create the programs, both targets and the shared quad. Zero dimensions
    /// are clamped to one.
    pub fn new(
        gl: &glow::Context,
        resources: &mut Resources,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let width = width.max(1);
        let height = height.max(1);

        let light = create_light_program(gl, resources)?;
        let apply = match create_apply_program(gl, resources) {
            Ok(program) => program,
            Err(error) => {
                resources.remove_program(light.shader);
                return Err(error);
            }
        };

        let (target, framebuffer) = match create_target(gl, resources, width, height) {
            Ok(target) => target,
            Err(error) => {
                resources.remove_program(light.shader);
                resources.remove_program(apply.shader);
                return Err(error);
            }
        };
        let (lit, lit_framebuffer) = match create_target(gl, resources, width, height) {
            Ok(target) => target,
            Err(error) => {
                resources.remove_render_target(target);
                resources.remove_program(light.shader);
                resources.remove_program(apply.shader);
                return Err(error);
            }
        };

        // Full-screen quad shared by the light and apply passes.
        let vertices: [f32; 12] = [
            -1.0, -1.0, 1.0, -1.0, 1.0, 1.0, //
            -1.0, -1.0, 1.0, 1.0, -1.0, 1.0,
        ];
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
            target,
            framebuffer,
            lit,
            lit_framebuffer,
            light,
            apply,
            vao,
            vbo,
            width,
            height,
            ambient: [0.0; 3],
            enabled: true,
        })
    }

    /// Reallocate both targets to `width` x `height` pixels.
    ///
    /// No-op when the size is unchanged. The new targets are allocated in full
    /// before the old ones are released, so a failure keeps the previous map.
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

        let Ok((target, framebuffer)) = create_target(gl, resources, width, height) else {
            return;
        };
        let Ok((lit, lit_framebuffer)) = create_target(gl, resources, width, height) else {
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

    /// Set the ambient colour used by the next [`LightMap::clear`].
    ///
    /// The colour is clamped to `0..=1`; `NaN` channels become zero.
    pub fn set_ambient(&mut self, ambient: [f32; 3]) {
        self.ambient = clamp_ambient(ambient);
    }

    /// The current (already clamped) ambient colour.
    pub fn ambient(&self) -> [f32; 3] {
        self.ambient
    }

    /// Enable or disable the light pass.
    ///
    /// While disabled, [`LightMap::clear`] and [`LightMap::add_light`] do
    /// nothing and [`LightMap::apply`] returns the scene texture unchanged, so
    /// rendering stays correct without lighting.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Whether the light pass is enabled.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Bind the light target, clear it to the configured ambient and switch to
    /// additive blending for the following [`LightMap::add_light`] calls.
    ///
    /// Does nothing while the light pass is disabled.
    pub fn clear(&mut self, gl: &glow::Context) {
        if !self.enabled {
            return;
        }
        let ambient = self.ambient;
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.framebuffer));
            gl.viewport(0, 0, self.width as i32, self.height as i32);
            gl.clear_color(ambient[0], ambient[1], ambient[2], 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
            gl.enable(glow::BLEND);
            gl.blend_func(glow::ONE, glow::ONE);
        }
    }

    /// Add one light to the map. Call after [`LightMap::clear`].
    ///
    /// `view_proj` must be the same camera transform used to render the scene
    /// so the light aligns with the world. Degenerate lights are skipped, as is
    /// everything while the light pass is disabled.
    pub fn add_light(
        &mut self,
        gl: &glow::Context,
        resources: &Resources,
        view_proj: &Mat4,
        light: PointLight,
    ) {
        if !self.enabled {
            return;
        }
        if !light.radius.is_finite()
            || light.radius <= 0.0
            || !light.intensity.is_finite()
            || light.intensity <= 0.0
        {
            return;
        }
        let Some(program) = resources.get_program(self.light.shader) else {
            return;
        };
        let matrix = view_proj.to_cols_array();
        let color = [
            finite_non_negative(light.color[0]),
            finite_non_negative(light.color[1]),
            finite_non_negative(light.color[2]),
        ];
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.framebuffer));
            gl.viewport(0, 0, self.width as i32, self.height as i32);
            gl.use_program(Some(program));
            gl.uniform_matrix_4_f32_slice(self.light.u_view_proj.as_ref(), false, &matrix);
            gl.uniform_2_f32(
                self.light.u_center.as_ref(),
                light.position[0],
                light.position[1],
            );
            gl.uniform_1_f32(self.light.u_radius.as_ref(), light.radius);
            gl.uniform_3_f32(self.light.u_color.as_ref(), color[0], color[1], color[2]);
            gl.uniform_1_f32(self.light.u_intensity.as_ref(), light.intensity);
            self.draw(gl);
            gl.use_program(None);
        }
    }

    /// Multiply `scene` by the accumulated light into the lit target and
    /// return the lit colour texture.
    ///
    /// Returns `None` if a handle has been released. While the light pass is
    /// disabled the scene texture is returned unchanged. The default
    /// framebuffer is left unbound and alpha blending is restored for
    /// subsequent drawing.
    pub fn apply(
        &mut self,
        gl: &glow::Context,
        resources: &Resources,
        scene: Texture2D,
    ) -> Option<Texture2D> {
        if !self.enabled {
            return Some(scene);
        }
        let light_texture = resources.get_render_target(self.target)?.texture;
        let scene_texture = resources.get_texture(scene)?;
        let light_texture = resources.get_texture(light_texture)?;
        let program = resources.get_program(self.apply.shader)?;

        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.lit_framebuffer));
            gl.viewport(0, 0, self.width as i32, self.height as i32);
            gl.disable(glow::BLEND);
            gl.use_program(Some(program));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(scene_texture));
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(light_texture));
            gl.uniform_1_i32(self.apply.u_scene.as_ref(), 0);
            gl.uniform_1_i32(self.apply.u_light.as_ref(), 1);
            self.draw(gl);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.use_program(None);
            gl.enable(glow::BLEND);
            gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
        }
        resources
            .get_render_target(self.lit)
            .map(|target| target.texture)
    }

    /// Draw the shared quad.
    ///
    /// # Safety
    ///
    /// A program and the quad VAO must be usable and the GL context current.
    unsafe fn draw(&self, gl: &glow::Context) {
        unsafe {
            gl.bind_vertex_array(Some(self.vao));
            gl.draw_arrays(glow::TRIANGLES, 0, 6);
            gl.bind_vertex_array(None);
        }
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

    /// Release every GPU object owned by the light map.
    ///
    /// Programs and targets are removed from `resources`, so their deletion
    /// happens on the next [`Resources::flush_deletions`]. The GL context must
    /// be current.
    pub fn destroy(self, gl: &glow::Context, resources: &mut Resources) {
        unsafe {
            gl.delete_vertex_array(self.vao);
            gl.delete_buffer(self.vbo);
        }
        resources.remove_program(self.light.shader);
        resources.remove_program(self.apply.shader);
        resources.remove_render_target(self.target);
        resources.remove_render_target(self.lit);
    }
}
