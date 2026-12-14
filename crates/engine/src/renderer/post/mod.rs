//! Engine-generic multi-pass post-processing chain.
//!
//! Scene geometry is drawn into an off-screen [`RenderTarget`](crate::resources::RenderTarget)
//! while a [`PostProcess`] is active. Resolving then runs a presentation-only
//! chain of full-screen passes:
//!
//! 1. **Bright pass** – extract the part of the image above a luminance
//!    threshold, once per bloom level (half and quarter resolution).
//! 2. **Separable Gaussian blur** – a horizontal then a vertical pass per
//!    level, ping-ponging between two targets (a cheap two-level bloom).
//! 3. **Composite** – add the blurred levels back onto the scene, tone map
//!    (Reinhard with exposure), colour grade (gain, saturation, contrast),
//!    apply the vignette and finally resolve to the default framebuffer.
//!
//! The chain is purely presentational: it never feeds back into the
//! simulation, so it cannot affect determinism or the state checksum.
//!
//! Everything here is explicit state: no globals, no static mutables. The
//! `unsafe` GL calls are confined to the chain's methods, whose contracts
//! (current context on the calling thread) mirror [`crate::resources`].
//!
//! # Layout
//!
//! - `shaders`: embedded GLSL sources and the CPU mirror of their maths.
//! - `settings`: [`PostSettings`] and the legacy [`PostEffect`] overlay.
//! - `chain`: [`PostProcess`], its render targets and passes.

mod chain;
mod settings;
mod shaders;

#[cfg(test)]
mod tests;

pub use chain::{PostProcess, BLOOM_LEVELS};
pub use settings::{PostEffect, PostSettings};
pub use shaders::{
    bright_pass, grade_color, luminance, tone_map, vignette_factor, BLUR_FRAGMENT_SHADER_SRC,
    BRIGHT_PASS_FRAGMENT_SHADER_SRC, COMPOSITE_FRAGMENT_SHADER_SRC, POST_VERTEX_SHADER_SRC,
};
