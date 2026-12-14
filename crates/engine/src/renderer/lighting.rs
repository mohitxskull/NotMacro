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

use glam::Mat4;
use glow::HasContext;

use crate::resources::{FilterMode, RenderTarget, Resources, Shader, Texture2D};

use super::batch::extend_f32_bytes;

/// Upper bound applied to every accumulated light channel.
///
/// The light map is an 8-bit target, so values above one already brighten the
/// scene; clamping keeps extreme stacks of lights finite and predictable.
pub const MAX_LIGHT: f32 = 4.0;

/// GLSL 330 core vertex shader for one additive light quad.
///
/// `a_corner` is the unit quad in `-1..=1`; it is scaled by `u_radius` and
/// offset by `u_center` (both world pixels) before the camera transform.
pub const LIGHT_VERTEX_SHADER_SRC: &str = r#"#version 330 core
layout(location = 0) in vec2 a_corner;

uniform mat4 u_view_proj;
uniform vec2 u_center;
uniform float u_radius;

out vec2 v_local;

void main() {
    v_local = a_corner * u_radius;
    vec2 world = u_center + v_local;
    gl_Position = u_view_proj * vec4(world, 0.0, 1.0);
}
"#;

/// GLSL 330 core fragment shader for one additive light.
///
/// The falloff is quadratic and clamped to the light radius:
/// `intensity * (1 - d / radius)^2` for `d < radius`, zero outside. This
/// matches [`attenuation`] on the CPU side.
pub const LIGHT_FRAGMENT_SHADER_SRC: &str = r#"#version 330 core
in vec2 v_local;

out vec4 out_color;

uniform vec3 u_color;
uniform float u_radius;
uniform float u_intensity;

void main() {
    float distance = length(v_local);
    float x = clamp(distance / max(u_radius, 1e-4), 0.0, 1.0);
    float falloff = (1.0 - x) * (1.0 - x);
    float amount = falloff * max(u_intensity, 0.0);
    out_color = vec4(u_color * amount, amount);
}
"#;

/// GLSL 330 core vertex shader for the apply pass (full-screen quad).
pub const APPLY_VERTEX_SHADER_SRC: &str = r#"#version 330 core
layout(location = 0) in vec2 a_pos;

out vec2 v_uv;

void main() {
    v_uv = a_pos * 0.5 + 0.5;
    gl_Position = vec4(a_pos, 0.0, 1.0);
}
"#;

/// GLSL 330 core fragment shader: multiply the scene by the accumulated light.
pub const APPLY_FRAGMENT_SHADER_SRC: &str = r#"#version 330 core
in vec2 v_uv;

out vec4 out_color;

uniform sampler2D u_scene;
uniform sampler2D u_light;

void main() {
    vec4 scene = texture(u_scene, v_uv);
    vec3 light = texture(u_light, v_uv).rgb;
    out_color = vec4(scene.rgb * light, scene.a);
}
"#;

/// A radial light in world space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointLight {
    /// Centre in world pixels (Y-down, matching the 2D renderer).
    pub position: [f32; 2],
    /// Influence radius in world pixels. Zero disables the light.
    pub radius: f32,
    /// Linear RGB colour of the light.
    pub color: [f32; 3],
    /// Multiplier applied to the radial falloff.
    pub intensity: f32,
}

impl PointLight {
    /// Create a light.
    pub fn new(position: [f32; 2], radius: f32, color: [f32; 3], intensity: f32) -> Self {
        Self {
            position,
            radius,
            color,
            intensity,
        }
    }
}

/// A finite non-negative value, or zero.
fn finite_non_negative(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

/// Quadratic, radius-clamped radial falloff.
///
/// Returns `intensity` at the centre, decreases smoothly to zero at
/// `distance == radius`, and stays zero beyond it. Non-finite inputs and
/// non-positive radii/intensities yield zero.
pub fn attenuation(distance: f32, radius: f32, intensity: f32) -> f32 {
    if !distance.is_finite() || !radius.is_finite() || !intensity.is_finite() {
        return 0.0;
    }
    if radius <= 0.0 || intensity <= 0.0 {
        return 0.0;
    }
    let x = (distance.max(0.0) / radius).clamp(0.0, 1.0);
    let falloff = (1.0 - x) * (1.0 - x);
    (falloff * intensity).clamp(0.0, MAX_LIGHT)
}

/// Clamp one ambient channel to `0..=1`, mapping `NaN` to zero.
fn clamp_ambient_channel(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

/// Clamp an ambient colour to the `0..=1` range, replacing `NaN` channels with
/// zero (infinities clamp to the nearest bound).
pub fn clamp_ambient(ambient: [f32; 3]) -> [f32; 3] {
    [
        clamp_ambient_channel(ambient[0]),
        clamp_ambient_channel(ambient[1]),
        clamp_ambient_channel(ambient[2]),
    ]
}

/// Colour contribution of one light at a world-space point.
pub fn light_contribution(light: &PointLight, point: [f32; 2]) -> [f32; 3] {
    let dx = point[0] - light.position[0];
    let dy = point[1] - light.position[1];
    let amount = attenuation(
        dx.hypot(dy),
        finite_non_negative(light.radius),
        finite_non_negative(light.intensity),
    );
    [
        finite_non_negative(light.color[0]) * amount,
        finite_non_negative(light.color[1]) * amount,
        finite_non_negative(light.color[2]) * amount,
    ]
}

/// Accumulated light at a world-space point: clamped ambient plus every light,
/// clamped to [`MAX_LIGHT`] per channel.
///
/// This mirrors the GPU accumulation and is intentionally order independent.
pub fn sample_lights(ambient: [f32; 3], point: [f32; 2], lights: &[PointLight]) -> [f32; 3] {
    let mut total = clamp_ambient(ambient);
    for light in lights {
        let contribution = light_contribution(light, point);
        total[0] += contribution[0];
        total[1] += contribution[1];
        total[2] += contribution[2];
    }
    [
        total[0].clamp(0.0, MAX_LIGHT),
        total[1].clamp(0.0, MAX_LIGHT),
        total[2].clamp(0.0, MAX_LIGHT),
    ]
}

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

#[cfg(test)]
mod tests {
    use super::{
        attenuation, clamp_ambient, light_contribution, sample_lights, PointLight, MAX_LIGHT,
    };

    fn lamp(x: f32) -> PointLight {
        PointLight::new([x, 0.0], 10.0, [1.0, 0.5, 0.25], 1.0)
    }

    #[test]
    fn attenuation_peaks_at_the_centre_and_vanishes_at_the_radius() {
        assert_eq!(attenuation(0.0, 10.0, 2.0), 2.0);
        assert_eq!(attenuation(10.0, 10.0, 2.0), 0.0);
        assert_eq!(attenuation(25.0, 10.0, 2.0), 0.0);
    }

    #[test]
    fn attenuation_is_monotonically_decreasing() {
        let mut previous = attenuation(0.0, 10.0, 1.0);
        let mut distance = 0.5;
        while distance <= 10.0 {
            let current = attenuation(distance, 10.0, 1.0);
            assert!(current <= previous + 1e-6, "rose at {distance}");
            previous = current;
            distance += 0.5;
        }
    }

    #[test]
    fn attenuation_rejects_degenerate_inputs() {
        assert_eq!(attenuation(1.0, 0.0, 1.0), 0.0);
        assert_eq!(attenuation(1.0, -3.0, 1.0), 0.0);
        assert_eq!(attenuation(1.0, 10.0, 0.0), 0.0);
        assert_eq!(attenuation(f32::NAN, 10.0, 1.0), 0.0);
        assert_eq!(attenuation(1.0, f32::INFINITY, 1.0), 0.0);
    }

    #[test]
    fn ambient_is_clamped_and_sanitized() {
        assert_eq!(clamp_ambient([0.5, 1.5, -2.0]), [0.5, 1.0, 0.0]);
        assert_eq!(
            clamp_ambient([f32::NAN, f32::INFINITY, f32::NEG_INFINITY]),
            [0.0, 1.0, 0.0]
        );
    }

    #[test]
    fn light_contribution_scales_with_colour_and_falloff() {
        let light = lamp(0.0);
        let centre = light_contribution(&light, [0.0, 0.0]);
        assert!((centre[0] - 1.0).abs() < 1e-6);
        assert!((centre[1] - 0.5).abs() < 1e-6);
        assert!((centre[2] - 0.25).abs() < 1e-6);

        let edge = light_contribution(&light, [20.0, 0.0]);
        assert_eq!(edge, [0.0; 3]);
    }

    #[test]
    fn accumulation_is_additive() {
        let lights = [lamp(0.0), lamp(0.0)];
        let sum = sample_lights([0.0; 3], [0.0, 0.0], &lights);
        let single = sample_lights([0.0; 3], [0.0, 0.0], &[lamp(0.0)]);
        assert!((sum[0] - 2.0 * single[0]).abs() < 1e-6);
        assert!((sum[1] - 2.0 * single[1]).abs() < 1e-6);
    }

    #[test]
    fn accumulation_is_order_independent() {
        let lights = [lamp(-3.0), lamp(2.0), lamp(7.0)];
        let forward = sample_lights([0.1, 0.2, 0.3], [0.0, 0.0], &lights);
        let reversed = sample_lights(
            [0.1, 0.2, 0.3],
            [0.0, 0.0],
            &[lights[2], lights[1], lights[0]],
        );
        for channel in 0..3 {
            assert!((forward[channel] - reversed[channel]).abs() < 1e-6);
        }
    }

    #[test]
    fn accumulation_clamps_to_the_maximum() {
        let lights = vec![lamp(0.0); 32];
        let sum = sample_lights([1.0; 3], [0.0, 0.0], &lights);
        for channel in sum {
            assert!(channel <= MAX_LIGHT);
        }
        assert_eq!(sum[0], MAX_LIGHT);
    }

    #[test]
    fn ambient_survives_with_no_lights() {
        assert_eq!(
            sample_lights([0.2, 0.4, 0.6], [5.0, 5.0], &[]),
            [0.2, 0.4, 0.6]
        );
    }
}
