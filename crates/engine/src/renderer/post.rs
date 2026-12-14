//! Engine-generic full-screen post-processing pass.
//!
//! Scene geometry is drawn into an off-screen [`RenderTarget`] while a
//! [`PostProcess`] is active, then a single full-screen triangle applies the
//! selected [`PostEffect`] while resolving to the default framebuffer.
//!
//! Everything here is explicit state: no globals, no static mutables. The
//! `unsafe` GL calls are confined to this module's methods, whose contracts
//! (current context on the calling thread) mirror [`crate::resources`].

use glow::HasContext;

use crate::resources::{FilterMode, RenderTarget, Resources, Shader, Texture2D};

use super::batch::extend_f32_bytes;

/// GLSL 330 core vertex shader: one oversized triangle covering the viewport.
pub const POST_VERTEX_SHADER_SRC: &str = r#"#version 330 core
layout(location = 0) in vec2 a_pos;

out vec2 v_uv;

void main() {
    v_uv = a_pos * 0.5 + 0.5;
    gl_Position = vec4(a_pos, 0.0, 1.0);
}
"#;

/// GLSL 330 core fragment shader. `u_effect` selects the post effect:
/// `0` none, `1` tint, `2` vignette, `3` palette swap.
pub const POST_FRAGMENT_SHADER_SRC: &str = r#"#version 330 core
in vec2 v_uv;

out vec4 out_color;

uniform sampler2D u_texture;
uniform int u_effect;
uniform vec2 u_screen;
uniform vec4 u_tint;
uniform vec3 u_palette_from;
uniform vec3 u_palette_to;
uniform float u_strength;
uniform float u_time;

void main() {
    vec4 src = texture(u_texture, v_uv);
    vec4 color = src;

    if (u_effect == 1) {
        // Tint: multiply, preserving alpha.
        color = src * u_tint;
    } else if (u_effect == 2) {
        // Vignette: darken towards the corners, aspect-corrected.
        vec2 d = v_uv - vec2(0.5);
        d.x *= u_screen.x / max(u_screen.y, 1.0);
        float v = smoothstep(0.3, 0.75, length(d));
        float amount = clamp(u_strength, 0.0, 1.0);
        color.rgb = mix(src.rgb, src.rgb * (1.0 - amount), v);
    } else if (u_effect == 3) {
        // Palette swap: map luminance between two colours.
        float luma = dot(src.rgb, vec3(0.299, 0.587, 0.114));
        color = vec4(mix(u_palette_from, u_palette_to, luma), src.a);
    }

    // `u_time` is available for time-driven effects; the built-in effects are
    // static, so it is deliberately not referenced here.
    out_color = color;
}
"#;

/// A built-in post-processing effect.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum PostEffect {
    /// Pass the scene through unchanged.
    #[default]
    None,
    /// Multiply the scene by an RGBA colour.
    Tint([f32; 4]),
    /// Darken towards the screen corners. `strength` is clamped to `0..=1`.
    Vignette { strength: f32 },
    /// Remap luminance from `from` (dark) to `to` (bright).
    PaletteSwap { from: [f32; 3], to: [f32; 3] },
}

impl PostEffect {
    /// Integer code understood by the fragment shader.
    fn code(self) -> i32 {
        match self {
            PostEffect::None => 0,
            PostEffect::Tint(_) => 1,
            PostEffect::Vignette { .. } => 2,
            PostEffect::PaletteSwap { .. } => 3,
        }
    }
}

/// Owns the off-screen target, the effect shader and the full-screen triangle.
pub struct PostProcess {
    target: RenderTarget,
    framebuffer: glow::Framebuffer,
    program: Shader,
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    effect: PostEffect,
    time: f32,
    width: u32,
    height: u32,
    u_texture: Option<glow::UniformLocation>,
    u_effect: Option<glow::UniformLocation>,
    u_screen: Option<glow::UniformLocation>,
    u_tint: Option<glow::UniformLocation>,
    u_palette_from: Option<glow::UniformLocation>,
    u_palette_to: Option<glow::UniformLocation>,
    u_strength: Option<glow::UniformLocation>,
    u_time: Option<glow::UniformLocation>,
}

impl PostProcess {
    /// Create the shader, the off-screen target and the full-screen triangle.
    ///
    /// The program and target are registered in `resources`; the VAO/VBO are
    /// owned directly by this struct. Zero dimensions are clamped to 1.
    pub fn new(
        gl: &glow::Context,
        resources: &mut Resources,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let width = width.max(1);
        let height = height.max(1);

        let program =
            resources.create_program(gl, POST_VERTEX_SHADER_SRC, POST_FRAGMENT_SHADER_SRC)?;
        let gl_program = resources
            .get_program(program)
            .ok_or("program vanished right after creation")?;
        let (
            u_texture,
            u_effect,
            u_screen,
            u_tint,
            u_palette_from,
            u_palette_to,
            u_strength,
            u_time,
        ) = unsafe {
            (
                gl.get_uniform_location(gl_program, "u_texture"),
                gl.get_uniform_location(gl_program, "u_effect"),
                gl.get_uniform_location(gl_program, "u_screen"),
                gl.get_uniform_location(gl_program, "u_tint"),
                gl.get_uniform_location(gl_program, "u_palette_from"),
                gl.get_uniform_location(gl_program, "u_palette_to"),
                gl.get_uniform_location(gl_program, "u_strength"),
                gl.get_uniform_location(gl_program, "u_time"),
            )
        };

        let target = resources.create_render_target(gl, width, height, FilterMode::Linear)?;
        let framebuffer = resources
            .get_render_target(target)
            .map(|t| t.framebuffer)
            .ok_or("render target vanished right after creation")?;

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
            target,
            framebuffer,
            program,
            vao,
            vbo,
            effect: PostEffect::None,
            time: 0.0,
            width,
            height,
            u_texture,
            u_effect,
            u_screen,
            u_tint,
            u_palette_from,
            u_palette_to,
            u_strength,
            u_time,
        })
    }

    /// Reallocate the off-screen target to `width` x `height` pixels.
    ///
    /// No-op when the size is unchanged. If allocation fails the previous
    /// target is kept, so the pass remains usable.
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

        if let Ok(target) = resources.create_render_target(gl, width, height, FilterMode::Linear) {
            if let Some(framebuffer) = resources.get_render_target(target).map(|t| t.framebuffer) {
                resources.remove_render_target(self.target);
                self.target = target;
                self.framebuffer = framebuffer;
                self.width = width;
                self.height = height;
            } else {
                resources.remove_render_target(target);
            }
        }
    }

    /// Bind the off-screen framebuffer, set its viewport and clear it. Draw the
    /// scene between this call and [`PostProcess::end_and_apply`].
    ///
    /// The target persists between frames, so it is cleared to transparent
    /// black here: uncovered pixels then stay transparent instead of showing
    /// the previous frame, and the resolve blends them over whatever the
    /// default framebuffer already holds.
    pub fn begin(&mut self, gl: &glow::Context) {
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.framebuffer));
            gl.viewport(0, 0, self.width as i32, self.height as i32);
            gl.clear_color(0.0, 0.0, 0.0, 0.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
        }
    }

    /// Resolve the off-screen target to the default framebuffer through the
    /// currently selected effect, using a screen-sized viewport.
    pub fn end_and_apply(
        &mut self,
        gl: &glow::Context,
        resources: &Resources,
        screen_w: u32,
        screen_h: u32,
    ) {
        let Some(program) = resources.get_program(self.program) else {
            return;
        };
        let Some(target) = resources.get_render_target(self.target) else {
            return;
        };

        let (tint, palette_from, palette_to, strength) = match self.effect {
            PostEffect::None => ([1.0; 4], [0.0; 3], [0.0; 3], 0.0),
            PostEffect::Tint(color) => (color, [0.0; 3], [0.0; 3], 0.0),
            PostEffect::Vignette { strength } => ([1.0; 4], [0.0; 3], [0.0; 3], strength),
            PostEffect::PaletteSwap { from, to } => ([1.0; 4], from, to, 1.0),
        };

        let screen_w = screen_w.max(1);
        let screen_h = screen_h.max(1);

        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.viewport(0, 0, screen_w as i32, screen_h as i32);

            gl.use_program(Some(program));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, resources.get_texture(target.texture));

            gl.uniform_1_i32(self.u_texture.as_ref(), 0);
            gl.uniform_1_i32(self.u_effect.as_ref(), self.effect.code());
            gl.uniform_2_f32(self.u_screen.as_ref(), screen_w as f32, screen_h as f32);
            gl.uniform_4_f32(self.u_tint.as_ref(), tint[0], tint[1], tint[2], tint[3]);
            gl.uniform_3_f32(
                self.u_palette_from.as_ref(),
                palette_from[0],
                palette_from[1],
                palette_from[2],
            );
            gl.uniform_3_f32(
                self.u_palette_to.as_ref(),
                palette_to[0],
                palette_to[1],
                palette_to[2],
            );
            gl.uniform_1_f32(self.u_strength.as_ref(), strength);
            gl.uniform_1_f32(self.u_time.as_ref(), self.time);

            gl.bind_vertex_array(Some(self.vao));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.bind_vertex_array(None);

            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.use_program(None);
        }
    }

    /// Select the effect applied by the next [`PostProcess::end_and_apply`].
    pub fn set_effect(&mut self, effect: PostEffect) {
        self.effect = effect;
    }

    /// The currently selected effect.
    pub fn effect(&self) -> PostEffect {
        self.effect
    }

    /// Supply a time value (seconds or ticks, caller's choice) for effects that
    /// use `u_time`. Built-in effects are static and ignore it.
    pub fn set_time(&mut self, time: f32) {
        self.time = time;
    }

    /// Off-screen target size in pixels.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The colour texture of the off-screen target, if still alive.
    pub fn texture(&self, resources: &Resources) -> Option<Texture2D> {
        resources.get_render_target(self.target).map(|t| t.texture)
    }

    /// Release the GPU objects owned by this pass.
    ///
    /// The program and render target are removed from `resources`, so their
    /// deletion happens on the next [`Resources::flush_deletions`]. The GL
    /// context must be current.
    pub fn destroy(self, gl: &glow::Context, resources: &mut Resources) {
        unsafe {
            gl.delete_vertex_array(self.vao);
            gl.delete_buffer(self.vbo);
        }
        resources.remove_program(self.program);
        resources.remove_render_target(self.target);
    }
}

#[cfg(test)]
mod tests {
    use super::PostEffect;

    #[test]
    fn effect_codes_are_distinct() {
        let codes = [
            PostEffect::None.code(),
            PostEffect::Tint([1.0; 4]).code(),
            PostEffect::Vignette { strength: 0.5 }.code(),
            PostEffect::PaletteSwap {
                from: [0.0; 3],
                to: [1.0; 3],
            }
            .code(),
        ];
        for (i, a) in codes.iter().enumerate() {
            for b in &codes[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    #[test]
    fn default_effect_is_none() {
        assert_eq!(PostEffect::default(), PostEffect::None);
    }
}
