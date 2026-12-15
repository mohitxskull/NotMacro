//! Post-processing shader sources and the CPU mirror of their maths.
//!
//! Every GLSL stage is a real file under `crates/engine/shaders/`, embedded at
//! build time with [`include_str!`]. The helper functions below reproduce the
//! shader arithmetic on the CPU so it can be tested headlessly and reused by
//! callers that need the same result without a GPU.
//!
//! # Colour space
//!
//! The whole pipeline stores gamma-encoded (sRGB) values: every texture and
//! render target is plain `RGBA8`, not `SRGB8_ALPHA8`, so no hardware decode or
//! encode happens. The helpers below therefore operate on the stored values,
//! exactly like the shaders do. The engine does not yet have a linear-light
//! stage; adding one means sRGB texture formats (or explicit decode/encode in
//! the shaders), which is a resource-layer change.

/// GLSL 330 core vertex shader: one oversized triangle covering the viewport.
pub(crate) const POST_VERTEX_SHADER_SRC: &str = include_str!("../../../shaders/post.vert.glsl");

/// GLSL 330 core bright-pass fragment shader. Keeps the colour above
/// `u_threshold` (weighted by the Rec. 709 luminance) for the bloom blur.
pub(crate) const BRIGHT_PASS_FRAGMENT_SHADER_SRC: &str =
    include_str!("../../../shaders/bright.frag.glsl");

/// GLSL 330 core separable Gaussian blur fragment shader. `u_direction` is
/// `(1, 0)` for the horizontal pass and `(0, 1)` for the vertical one;
/// `u_texel` is one over the target size in pixels.
pub(crate) const BLUR_FRAGMENT_SHADER_SRC: &str = include_str!("../../../shaders/blur.frag.glsl");

/// GLSL 330 core composite fragment shader: bloom add, Reinhard tone mapping
/// with exposure, gain/saturation/contrast grading and the vignette.
pub(crate) const COMPOSITE_FRAGMENT_SHADER_SRC: &str =
    include_str!("../../../shaders/composite.frag.glsl");

/// Rec. 709 luminance of a stored RGB colour.
///
/// The weights are the linear-light ones, but the inputs are gamma-encoded (see
/// the module's colour-space note), so this is a perceptual approximation, not
/// a photometric luminance.
pub fn luminance(rgb: [f32; 3]) -> f32 {
    rgb[0] * 0.2126 + rgb[1] * 0.7152 + rgb[2] * 0.0722
}

/// Bright-pass extraction matching the bloom shader.
pub fn bright_pass(rgb: [f32; 3], threshold: f32) -> [f32; 3] {
    let luma = luminance(rgb);
    let contribution = (luma - threshold).max(0.0) / luma.max(1e-4);
    [
        rgb[0] * contribution,
        rgb[1] * contribution,
        rgb[2] * contribution,
    ]
}

/// Reinhard tone mapping with exposure, matching the composite shader.
pub fn tone_map(rgb: [f32; 3], exposure: f32) -> [f32; 3] {
    let exposure = exposure.max(0.0);
    let mapped = |channel: f32| {
        let value = channel * exposure;
        value / (1.0 + value)
    };
    [mapped(rgb[0]), mapped(rgb[1]), mapped(rgb[2])]
}

/// Gain, saturation and contrast grading matching the composite shader.
pub fn grade_color(rgb: [f32; 3], grade: [f32; 3], saturation: f32, contrast: f32) -> [f32; 3] {
    let mut color = [rgb[0] * grade[0], rgb[1] * grade[1], rgb[2] * grade[2]];
    let luma = luminance(color);
    for channel in &mut color {
        *channel = luma + (*channel - luma) * saturation;
    }
    for channel in &mut color {
        *channel = (*channel - 0.5) * contrast + 0.5;
    }
    color
}

/// Smooth Hermite interpolation, the GLSL `smoothstep`.
fn smoothstep(edge0: f32, edge1: f32, value: f32) -> f32 {
    let span = edge1 - edge0;
    if span.abs() < f32::EPSILON {
        return if value < edge0 { 0.0 } else { 1.0 };
    }
    let t = ((value - edge0) / span).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Vignette multiplier at `uv` for a given aspect ratio and amount.
///
/// Returns `1.0` in the centre and down to `1.0 - amount` in the corners.
pub fn vignette_factor(uv: [f32; 2], aspect: f32, amount: f32) -> f32 {
    let mut dx = uv[0] - 0.5;
    let dy = uv[1] - 0.5;
    dx *= aspect.max(1e-4);
    let distance = (dx * dx + dy * dy).sqrt();
    let falloff = smoothstep(0.3, 0.75, distance);
    1.0 - falloff * amount.clamp(0.0, 1.0)
}

/// Size of bloom level `index` for a scene of `width` x `height`.
pub(super) fn level_size(width: u32, height: u32, index: usize) -> (u32, u32) {
    let divisor = 1u32 << (index + 1);
    ((width / divisor).max(1), (height / divisor).max(1))
}
