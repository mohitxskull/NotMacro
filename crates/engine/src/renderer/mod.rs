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
mod draw;
mod lighting;
mod post;
mod sprite_shaders;
mod texture_array;

#[cfg(test)]
mod tests;

// Games build draw lists through `DrawCommand`; batch internals stay inside
// the crate.
pub use batch::DrawCommand;
pub use camera::Camera2D;
pub use draw::Renderer;
pub use lighting::{
    attenuation, clamp_ambient, light_contribution, sample_lights, LightMap, PointLight, MAX_LIGHT,
};
#[allow(deprecated)]
pub use post::{
    bright_pass, grade_color, luminance, tone_map, vignette_factor, PostEffect, PostProcess,
    PostSettings, BLOOM_LEVELS,
};
// Public because `DrawCommand::ArraySprite` carries it; see the module docs.
pub use texture_array::TextureArray;
