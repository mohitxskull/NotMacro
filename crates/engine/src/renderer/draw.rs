//! The instanced 2D renderer: pipeline state and draw submission.

use super::batch::{
    configure_instance_attributes, extend_f32_bytes, set_instance_pointers, Batcher, Instance,
    FLOATS_PER_INSTANCE,
};
use super::sprite_shaders::{ARRAY_FRAGMENT_SHADER_SRC, FRAGMENT_SHADER_SRC, VERTEX_SHADER_SRC};
use super::Camera2D;

use std::marker::PhantomData;

use glow::HasContext;

use crate::context::GlContext;
use crate::error::EngineError;
use crate::resources::{FilterMode, Resources, Shader, Teardown, Texture2D};

/// Reject contexts older than the OpenGL 3.3 core the shaders target.
///
/// The context itself is requested by the runtime; this is a cheap sanity
/// check so an old driver produces a clear error instead of a shader log.
fn ensure_gl_33(gl: &glow::Context) -> Result<(), EngineError> {
    let version = unsafe { gl.get_parameter_string(glow::VERSION) };
    let mut parts = version.split_whitespace().next().unwrap_or("").split('.');
    let major = parts.next().and_then(|part| part.parse::<u32>().ok());
    let minor = parts.next().and_then(|part| part.parse::<u32>().ok());
    if let (Some(major), Some(minor)) = (major, minor) {
        if major < 3 || (major == 3 && minor < 3) {
            return Err(EngineError::message(format!(
                "OpenGL 3.3 core is required, but the driver reports {version}"
            )));
        }
    }
    Ok(())
}

/// Owns the instanced-draw pipeline and the pending command queue.
pub struct Renderer {
    pub(super) program: Shader,
    /// Second program for texture-array sprites (`sampler2DArray`).
    pub(super) array_program: Shader,
    pub(super) vao: glow::VertexArray,
    pub(super) quad_vbo: glow::Buffer,
    pub(super) instance_vbo: glow::Buffer,
    pub(super) white_texture: Texture2D,
    pub(super) u_view_proj: Option<glow::UniformLocation>,
    pub(super) u_texture: Option<glow::UniformLocation>,
    pub(super) u_array_view_proj: Option<glow::UniformLocation>,
    pub(super) u_array_texture: Option<glow::UniformLocation>,
    pub(super) instances: Vec<Instance>,
    /// Layer/texture bucketing state, reused across frames.
    pub(super) batcher: Batcher,
    /// Native-endian instance bytes in draw order, reused across frames for
    /// upload (packed directly, with no intermediate `Vec<f32>`).
    pub(super) packed_bytes: Vec<u8>,
    pub(super) instance_capacity: usize,
    pub(super) camera: Camera2D,
    pub(super) viewport: (f32, f32),
    /// Pins the renderer (which owns GL names) to the GL thread.
    _gl_thread: PhantomData<*mut ()>,
}

impl Renderer {
    /// Create the shader, VAO, quad and instance buffer.
    ///
    /// GPU objects created here are owned directly by the renderer except the
    /// program and the 1x1 white texture, which are registered in `resources`
    /// so their lifetimes are generational and centrally managed.
    pub fn new(gl: &GlContext<'_>, resources: &mut Resources) -> Result<Self, EngineError> {
        ensure_gl_33(gl.glow())?;
        let gl = gl.glow();
        let program = resources.create_program(gl, VERTEX_SHADER_SRC, FRAGMENT_SHADER_SRC)?;
        let gl_program = resources
            .get_program(program)
            .ok_or_else(|| EngineError::message("program vanished right after creation"))?;
        let (u_view_proj, u_texture) = unsafe {
            (
                gl.get_uniform_location(gl_program, "u_view_proj"),
                gl.get_uniform_location(gl_program, "u_texture"),
            )
        };

        let array_program =
            resources.create_program(gl, VERTEX_SHADER_SRC, ARRAY_FRAGMENT_SHADER_SRC)?;
        let gl_array_program = resources
            .get_program(array_program)
            .ok_or_else(|| EngineError::message("array program vanished right after creation"))?;
        let (u_array_view_proj, u_array_texture) = unsafe {
            (
                gl.get_uniform_location(gl_array_program, "u_view_proj"),
                gl.get_uniform_location(gl_array_program, "u_texture"),
            )
        };

        // 1x1 opaque white pixel: solid shapes sample this texture.
        let white_texture =
            resources.create_texture(gl, 1, 1, Some(&[255, 255, 255, 255]), FilterMode::Nearest)?;

        let quad: [f32; 12] = [
            0.0, 0.0, 1.0, 0.0, 1.0, 1.0, //
            0.0, 0.0, 1.0, 1.0, 0.0, 1.0,
        ];

        let (vao, quad_vbo, instance_vbo) = unsafe {
            let vao = gl.create_vertex_array()?;
            gl.bind_vertex_array(Some(vao));

            let quad_vbo = gl.create_buffer()?;
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(quad_vbo));
            let mut quad_bytes = Vec::new();
            extend_f32_bytes(&mut quad_bytes, &quad);
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &quad_bytes, glow::STATIC_DRAW);
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, 8, 0);

            let instance_vbo = gl.create_buffer()?;
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(instance_vbo));
            let initial_capacity = 256usize;
            gl.buffer_data_size(
                glow::ARRAY_BUFFER,
                (initial_capacity * FLOATS_PER_INSTANCE * std::mem::size_of::<f32>()) as i32,
                glow::DYNAMIC_DRAW,
            );
            configure_instance_attributes(gl);
            set_instance_pointers(gl, 0);

            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            (vao, quad_vbo, instance_vbo)
        };

        unsafe {
            gl.enable(glow::BLEND);
            gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
            gl.disable(glow::DEPTH_TEST);
            gl.use_program(Some(gl_program));
            gl.uniform_1_i32(u_texture.as_ref(), 0);
            gl.use_program(None);
        }

        Ok(Self {
            program,
            array_program,
            vao,
            quad_vbo,
            instance_vbo,
            white_texture,
            u_view_proj,
            u_texture,
            u_array_view_proj,
            u_array_texture,
            instances: Vec::new(),
            batcher: Batcher::default(),
            packed_bytes: Vec::new(),
            instance_capacity: 256,
            camera: Camera2D::default(),
            viewport: (1280.0, 720.0),
            _gl_thread: PhantomData,
        })
    }

    /// Replace the camera used by the next [`Renderer::flush`].
    pub fn set_camera(&mut self, camera: Camera2D) {
        self.camera = camera;
    }

    /// The camera currently used for rendering.
    pub fn camera(&self) -> &Camera2D {
        &self.camera
    }

    /// Level-of-detail bucket for the current camera, see [`Camera2D::lod`].
    pub fn lod(&self) -> u8 {
        self.camera.lod()
    }

    /// Set the viewport size in pixels, used to build the projection.
    pub fn set_viewport(&mut self, width: f32, height: f32) {
        self.viewport = (width.max(1.0), height.max(1.0));
    }

    /// Discard all queued commands without drawing them.
    pub fn clear(&mut self) {
        self.instances.clear();
        // Keep `last_batch_count` consistent with the now-empty queue.
        self.batcher.discard();
    }

    /// Number of queued commands.
    pub fn pending(&self) -> usize {
        self.instances.len()
    }

    /// Resolve the raw GL program (useful for debugging).
    pub fn program(&self, resources: &Resources) -> Option<glow::Program> {
        resources.get_program(self.program)
    }

    /// Release all GPU objects owned by this renderer.
    ///
    /// Consumes `self`. The program and white texture are removed from
    /// `resources`, so their actual deletion happens on the next
    /// [`Resources::flush_deletions`] call. The GL context must be current.
    ///
    /// Returns a [`Teardown`] token, which is `#[must_use]`.
    #[must_use = "keep the teardown token until the GL context is gone"]
    pub fn destroy(self, gl: &GlContext<'_>, resources: &mut Resources) -> Teardown {
        let gl = gl.glow();
        unsafe {
            gl.delete_vertex_array(self.vao);
            gl.delete_buffer(self.quad_vbo);
            gl.delete_buffer(self.instance_vbo);
        }
        debug_assert!(
            resources.remove_program(self.program),
            "renderer program was already released"
        );
        debug_assert!(
            resources.remove_program(self.array_program),
            "renderer array program was already released"
        );
        debug_assert!(
            resources.remove_texture(self.white_texture),
            "renderer white texture was already released"
        );
        Teardown::released()
    }
}
