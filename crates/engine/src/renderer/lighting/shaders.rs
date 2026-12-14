//! Embedded GLSL sources for the light-map passes.
//!
//! Each stage is a real file under `crates/engine/shaders/`, compiled into the
//! binary at build time with [`include_str!`].

/// GLSL 330 core vertex shader for one additive light quad.
///
/// `a_corner` is the unit quad in `-1..=1`; it is scaled by `u_radius` and
/// offset by `u_center` (both world pixels) before the camera transform.
pub(crate) const LIGHT_VERTEX_SHADER_SRC: &str = include_str!("../../../shaders/light.vert.glsl");

/// GLSL 330 core fragment shader for one additive light.
///
/// The falloff is quadratic and clamped to the light radius:
/// `intensity * (1 - d / radius)^2` for `d < radius`, zero outside. This
/// matches [`attenuation`](super::attenuation) on the CPU side.
pub(crate) const LIGHT_FRAGMENT_SHADER_SRC: &str = include_str!("../../../shaders/light.frag.glsl");

/// GLSL 330 core vertex shader for the apply pass (full-screen quad).
pub(crate) const APPLY_VERTEX_SHADER_SRC: &str = include_str!("../../../shaders/apply.vert.glsl");

/// GLSL 330 core fragment shader: multiply the scene by the accumulated light.
pub(crate) const APPLY_FRAGMENT_SHADER_SRC: &str = include_str!("../../../shaders/apply.frag.glsl");
