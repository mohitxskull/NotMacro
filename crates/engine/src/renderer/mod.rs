//! Generic batched 2D renderer built on OpenGL 3.3 Core via `glow`.
//!
//! This module knows only about quads, sprites, UV rectangles, colours,
//! layers and instancing. It has no concepts of game objects, health or any
//! particular game genre.
//!
//! # Design
//!
//! One shader, one unit quad, one instance buffer. Every [`DrawCommand`] is
//! converted into a 64-byte instance record and accumulated by
//! [`Renderer::submit`]. [`Renderer::flush`] buckets by `layer` with a counting
//! sort, stably orders textures within each layer, uploads the instance buffer
//! once, and issues one `draw_arrays_instanced` call per contiguous batch.
//!
//! Coordinate convention: world **Y increases downward**, matching window
//! mouse coordinates. `x, y` for [`DrawCommand::Sprite`] and
//! [`DrawCommand::Rect`] is the **centre** of the box; [`DrawCommand::Circle`]
//! uses its centre and radius; [`DrawCommand::Line`] uses two endpoints.
//!
//! # Setup / per-frame
//!
//! ```ignore
//! // once:
//! let mut resources = Resources::new();
//! let mut renderer = Renderer::new(&gl, &mut resources)?;
//! // The game bakes its own atlas with the procedural primitives:
//! let atlas = AtlasBuilder::new(256).finish(&gl, &mut resources, FilterMode::Nearest)?;
//!
//! // per frame (inside Engine::run's callback, after the engine clears):
//! renderer.set_viewport(size.width as f32, size.height as f32);
//! renderer.set_camera(camera);
//! renderer.submit(DrawCommand::Sprite { texture: atlas.texture, x, y, w, h,
//!     rotation: 0.0, color: [1.0; 4], uv: uv.as_array(), layer: 0 });
//! renderer.flush(&gl, &resources);
//! resources.flush_deletions(&gl);
//! ```

mod batch;
mod camera;
mod lighting;
mod post;
mod sprite_shaders;
mod texture_array;

#[cfg(test)]
mod tests;

// Low-level batch plumbing stays public for engine internals and tests; games
// build draw lists through `DrawCommand`.
pub use batch::DrawCommand;
#[doc(hidden)]
pub use batch::{ArrayBinding, ArraySlice, Batch};
pub use camera::Camera2D;
#[doc(hidden)]
pub use camera::MAX_LOD;
pub use lighting::{
    attenuation, clamp_ambient, light_contribution, sample_lights, LightMap, PointLight,
    APPLY_FRAGMENT_SHADER_SRC, APPLY_VERTEX_SHADER_SRC, LIGHT_FRAGMENT_SHADER_SRC,
    LIGHT_VERTEX_SHADER_SRC, MAX_LIGHT,
};
pub use post::{
    bright_pass, grade_color, luminance, tone_map, vignette_factor, PostEffect, PostProcess,
    PostSettings, BLOOM_LEVELS, BLUR_FRAGMENT_SHADER_SRC, BRIGHT_PASS_FRAGMENT_SHADER_SRC,
    COMPOSITE_FRAGMENT_SHADER_SRC, POST_VERTEX_SHADER_SRC,
};
#[doc(hidden)]
pub use sprite_shaders::{ARRAY_FRAGMENT_SHADER_SRC, FRAGMENT_SHADER_SRC, VERTEX_SHADER_SRC};
// GPU-only handle with no game consumer yet; see the module docs for why it is
// hidden rather than advertised as public API.
#[doc(hidden)]
pub use texture_array::TextureArray;

use glow::HasContext;

use crate::error::EngineError;
use crate::resources::{FilterMode, Resources, Shader, Teardown, Texture2D};

use batch::{
    configure_instance_attributes, extend_f32_bytes, set_instance_pointers, Batcher, Instance,
    FLOATS_PER_INSTANCE,
};

/// Owns the instanced-draw pipeline and the pending command queue.
pub struct Renderer {
    program: Shader,
    /// Second program for texture-array sprites (`sampler2DArray`).
    array_program: Shader,
    vao: glow::VertexArray,
    quad_vbo: glow::Buffer,
    instance_vbo: glow::Buffer,
    white_texture: Texture2D,
    u_view_proj: Option<glow::UniformLocation>,
    u_texture: Option<glow::UniformLocation>,
    u_array_view_proj: Option<glow::UniformLocation>,
    u_array_texture: Option<glow::UniformLocation>,
    instances: Vec<Instance>,
    /// Layer/texture bucketing state, reused across frames.
    batcher: Batcher,
    /// CPU-side instance data in draw order, reused across frames.
    packed: Vec<f32>,
    /// Native-endian bytes of `packed`, reused across frames for upload.
    packed_bytes: Vec<u8>,
    instance_capacity: usize,
    camera: Camera2D,
    viewport: (f32, f32),
}

impl Renderer {
    /// Create the shader, VAO, quad and instance buffer.
    ///
    /// GPU objects created here are owned directly by the renderer except the
    /// program and the 1x1 white texture, which are registered in `resources`
    /// so their lifetimes are generational and centrally managed.
    pub fn new(gl: &glow::Context, resources: &mut Resources) -> Result<Self, EngineError> {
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
            packed: Vec::new(),
            packed_bytes: Vec::new(),
            instance_capacity: 256,
            camera: Camera2D::default(),
            viewport: (1280.0, 720.0),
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

    /// Mutable access to the camera (e.g. to pan during a frame).
    pub fn camera_mut(&mut self) -> &mut Camera2D {
        &mut self.camera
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
    pub fn destroy(self, gl: &glow::Context, resources: &mut Resources) -> Teardown {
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
