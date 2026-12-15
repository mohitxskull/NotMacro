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
//! - `passes`: the light/apply programs and the GPU passes of [`LightMap`].
//! - `targets`: light target allocation, resize and texture accessors.
//! - `tests`: headless coverage of the falloff and accumulation.

mod falloff;
mod passes;
mod shaders;
mod targets;

#[cfg(test)]
mod tests;

use std::marker::PhantomData;

use crate::renderer::gl_state::SavedGlState;
use crate::resources::RenderTarget;

use self::passes::{ApplyProgram, LightProgram};

pub use falloff::{
    attenuation, clamp_ambient, light_contribution, sample_lights, PointLight, MAX_LIGHT,
};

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
    /// GL state captured before the first light-pass call of this frame.
    /// Restored by [`LightMap::apply`] (or [`LightMap::destroy`]).
    saved: Option<SavedGlState>,
    /// Pins the light map (which owns GL names) to the GL thread.
    _gl_thread: PhantomData<*mut ()>,
}

impl LightMap {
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
}
