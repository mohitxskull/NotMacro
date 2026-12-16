//! The light/apply programs and the GPU passes of [`LightMap`].

use std::marker::PhantomData;

use glam::Mat4;
use glow::HasContext;

use crate::context::GlContext;
use crate::error::EngineError;
use crate::renderer::batch::extend_f32_bytes;
use crate::renderer::gl_state::SavedGlState;
use crate::resources::{RenderTargetFormat, Resources, Shader, Texture2D};

use super::falloff::{finite_non_negative, PointLight};
use super::shaders::{
    APPLY_FRAGMENT_SHADER_SRC, APPLY_VERTEX_SHADER_SRC, LIGHT_FRAGMENT_SHADER_SRC,
    LIGHT_VERTEX_SHADER_SRC,
};
use super::targets::{create_light_target, create_target};
use super::LightMap;

pub(super) struct LightProgram {
    pub(super) shader: Shader,
    u_view_proj: Option<glow::UniformLocation>,
    u_center: Option<glow::UniformLocation>,
    u_radius: Option<glow::UniformLocation>,
    u_color: Option<glow::UniformLocation>,
    u_intensity: Option<glow::UniformLocation>,
}

pub(super) struct ApplyProgram {
    pub(super) shader: Shader,
    u_scene: Option<glow::UniformLocation>,
    u_light: Option<glow::UniformLocation>,
}

fn create_light_program(
    gl: &glow::Context,
    resources: &mut Resources,
) -> Result<LightProgram, EngineError> {
    let shader =
        resources.create_program(gl, LIGHT_VERTEX_SHADER_SRC, LIGHT_FRAGMENT_SHADER_SRC)?;
    let program = resources
        .get_program(shader)
        .ok_or_else(|| EngineError::message("light program vanished right after creation"))?;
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
) -> Result<ApplyProgram, EngineError> {
    let shader =
        resources.create_program(gl, APPLY_VERTEX_SHADER_SRC, APPLY_FRAGMENT_SHADER_SRC)?;
    let program = resources
        .get_program(shader)
        .ok_or_else(|| EngineError::message("apply program vanished right after creation"))?;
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

impl LightMap {
    /// Create the programs, both targets and the shared quad. Zero dimensions
    /// are clamped to one.
    pub fn new(
        gl: &GlContext<'_>,
        resources: &mut Resources,
        width: u32,
        height: u32,
    ) -> Result<Self, EngineError> {
        let gl = gl.glow();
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

        let (target, framebuffer, format) = match create_light_target(gl, resources, width, height)
        {
            Ok(target) => target,
            Err(error) => {
                resources.remove_program(light.shader);
                resources.remove_program(apply.shader);
                return Err(error);
            }
        };
        let (lit, lit_framebuffer) =
            match create_target(gl, resources, width, height, RenderTargetFormat::Rgba8) {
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
            format,
            ambient: [0.0; 3],
            enabled: true,
            saved: None,
            _gl_thread: PhantomData,
        })
    }

    /// Bind the light target, clear it to the configured ambient and switch to
    /// additive blending for the following [`LightMap::add_light`] calls.
    ///
    /// The state that existed before this call is captured and restored by
    /// [`LightMap::apply`]. Does nothing while the light pass is disabled.
    pub fn clear(&mut self, gl: &GlContext<'_>) {
        if !self.enabled {
            return;
        }
        let gl = gl.glow();
        self.save_state(gl);
        let ambient = self.ambient;
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.framebuffer));
            gl.viewport(0, 0, self.width as i32, self.height as i32);
            // `clear_buffer` clears without mutating the clear colour, so the
            // caller's clear colour survives the light pass.
            gl.clear_buffer_f32_slice(glow::COLOR, 0, &[ambient[0], ambient[1], ambient[2], 1.0]);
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
        gl: &GlContext<'_>,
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
        let gl = gl.glow();
        self.save_state(gl);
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
    /// disabled the scene texture is returned unchanged.
    ///
    /// Restores the framebuffer, viewport and blend state captured before the
    /// first light-pass call of the frame, even on the error path.
    pub fn apply(
        &mut self,
        gl: &GlContext<'_>,
        resources: &Resources,
        scene: Texture2D,
    ) -> Option<Texture2D> {
        if !self.enabled {
            // A pass may have been started before lighting was disabled: put
            // the caller's GL state back before returning the scene as-is.
            self.restore_state(gl);
            return Some(scene);
        }
        let output = {
            let raw = gl.glow();
            // Snapshot is normally taken by `clear`/`add_light`; if neither
            // ran, capture now so the state this call changes is put back.
            if self.saved.is_none() {
                self.saved = Some(unsafe { SavedGlState::capture(raw) });
            }
            self.apply_to_lit(raw, resources, scene)
        };
        self.restore_state(gl);
        output
    }

    /// Put back the GL state captured before the light pass, if any, without
    /// drawing.
    ///
    /// Call this when a light pass was started (`clear`/`add_light`) but will
    /// not be resolved by [`LightMap::apply`] (for example the scene texture is
    /// unavailable).
    pub fn restore_state(&mut self, gl: &GlContext<'_>) {
        if let Some(saved) = self.saved.take() {
            unsafe { saved.restore(gl.glow()) };
        }
    }

    /// The actual multiply pass. Leaves GL state dirty for [`LightMap::apply`].
    fn apply_to_lit(
        &mut self,
        gl: &glow::Context,
        resources: &Resources,
        scene: Texture2D,
    ) -> Option<Texture2D> {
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
        }
        resources
            .get_render_target(self.lit)
            .map(|target| target.texture)
    }

    /// Capture the pre-pass GL state unless it is already captured.
    fn save_state(&mut self, gl: &glow::Context) {
        if self.saved.is_none() {
            self.saved = Some(unsafe { SavedGlState::capture(gl) });
        }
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

    /// Release every GPU object owned by the light map.
    ///
    /// Programs and targets are removed from `resources`, so their deletion
    /// happens on the next [`Resources::flush_deletions`]. The GL context must
    /// be current.
    pub fn destroy(self, gl: &GlContext<'_>, resources: &mut Resources) {
        let gl = gl.glow();
        // A light pass that never reached `apply` still holds the saved state.
        if let Some(saved) = self.saved {
            unsafe { saved.restore(gl) };
        }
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
