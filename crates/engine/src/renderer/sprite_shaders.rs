//! GLSL sources for the instanced 2D pipeline.
//!
//! The shader stages live as real files under `crates/engine/shaders/` and are
//! embedded at build time with [`include_str!`], so the binary never loads
//! assets at runtime.

/// GLSL 330 core vertex shader. One unit quad drawn `instance_count` times.
pub(crate) const VERTEX_SHADER_SRC: &str = include_str!("../../shaders/sprite.vert.glsl");

/// GLSL 330 core fragment shader. Shape 2 is a circle (alpha-masked), every
/// other shape samples the bound texture (solid shapes use a 1x1 white one).
pub(crate) const FRAGMENT_SHADER_SRC: &str = include_str!("../../shaders/sprite.frag.glsl");

/// GLSL 330 core fragment shader for texture-array sprites. It shares the
/// vertex stage with [`VERTEX_SHADER_SRC`] and samples `sampler2DArray` at the
/// per-instance layer carried in `i_meta.w`.
pub(crate) const ARRAY_FRAGMENT_SHADER_SRC: &str = include_str!("../../shaders/array.frag.glsl");
