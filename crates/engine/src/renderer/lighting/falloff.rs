//! CPU mirror of the light falloff: radial attenuation and accumulation.
//!
//! The functions here match the GPU light and apply shaders, so light levels
//! can be queried and tested without a GL context.

/// Upper bound applied to every accumulated light channel by the CPU mirror.
///
/// The GPU light target is a 16-bit float texture (`RenderTargetFormat::Rgba16F`),
/// so additive accumulation keeps values above `1.0` and `MAX_LIGHT > 1`
/// actually brightens the scene instead of saturating at white. (Drivers
/// without half-float colour buffers fall back to RGBA8, where accumulation
/// still saturates.) These functions mirror that HDR behaviour and clamp to
/// keep extreme stacks of lights finite and predictable.
pub const MAX_LIGHT: f32 = 4.0;

/// Largest light channel the GPU target can represent, given its format.
///
/// The HDR path stores [`MAX_LIGHT`]; the RGBA8 fallback saturates at `1.0`.
/// [`LightMap::max_light`](super::LightMap::max_light) applies this to the
/// format actually allocated at runtime.
pub fn max_light_for(format: crate::resources::RenderTargetFormat) -> f32 {
    match format {
        crate::resources::RenderTargetFormat::Rgba16F => MAX_LIGHT,
        crate::resources::RenderTargetFormat::Rgba8 => 1.0,
    }
}

/// A radial light in world space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointLight {
    /// Centre in world pixels (Y-down, matching the 2D renderer).
    pub position: [f32; 2],
    /// Influence radius in world pixels. Zero disables the light.
    pub radius: f32,
    /// Linear RGB colour of the light.
    pub color: [f32; 3],
    /// Multiplier applied to the radial falloff.
    pub intensity: f32,
}

impl PointLight {
    /// Create a light.
    pub fn new(position: [f32; 2], radius: f32, color: [f32; 3], intensity: f32) -> Self {
        Self {
            position,
            radius,
            color,
            intensity,
        }
    }
}

/// A finite non-negative value, or zero.
pub(super) fn finite_non_negative(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

/// Quadratic, radius-clamped radial falloff.
///
/// Returns `intensity` at the centre, decreases smoothly to zero at
/// `distance == radius`, and stays zero beyond it. Non-finite inputs and
/// non-positive radii/intensities yield zero.
pub fn attenuation(distance: f32, radius: f32, intensity: f32) -> f32 {
    if !distance.is_finite() || !radius.is_finite() || !intensity.is_finite() {
        return 0.0;
    }
    if radius <= 0.0 || intensity <= 0.0 {
        return 0.0;
    }
    let x = (distance.max(0.0) / radius).clamp(0.0, 1.0);
    let falloff = (1.0 - x) * (1.0 - x);
    (falloff * intensity).clamp(0.0, MAX_LIGHT)
}

/// Clamp one ambient channel to `0..=1`, mapping `NaN` to zero.
fn clamp_ambient_channel(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

/// Clamp an ambient colour to the `0..=1` range, replacing `NaN` channels with
/// zero (infinities clamp to the nearest bound).
pub fn clamp_ambient(ambient: [f32; 3]) -> [f32; 3] {
    [
        clamp_ambient_channel(ambient[0]),
        clamp_ambient_channel(ambient[1]),
        clamp_ambient_channel(ambient[2]),
    ]
}

/// Colour contribution of one light at a world-space point.
pub fn light_contribution(light: &PointLight, point: [f32; 2]) -> [f32; 3] {
    let dx = point[0] - light.position[0];
    let dy = point[1] - light.position[1];
    let amount = attenuation(
        dx.hypot(dy),
        finite_non_negative(light.radius),
        finite_non_negative(light.intensity),
    );
    [
        finite_non_negative(light.color[0]) * amount,
        finite_non_negative(light.color[1]) * amount,
        finite_non_negative(light.color[2]) * amount,
    ]
}

/// Accumulated light at a world-space point: clamped ambient plus every light,
/// clamped to [`MAX_LIGHT`] per channel.
///
/// This mirrors the GPU accumulation and is intentionally order independent.
pub fn sample_lights(ambient: [f32; 3], point: [f32; 2], lights: &[PointLight]) -> [f32; 3] {
    let mut total = clamp_ambient(ambient);
    for light in lights {
        let contribution = light_contribution(light, point);
        total[0] += contribution[0];
        total[1] += contribution[1];
        total[2] += contribution[2];
    }
    [
        total[0].clamp(0.0, MAX_LIGHT),
        total[1].clamp(0.0, MAX_LIGHT),
        total[2].clamp(0.0, MAX_LIGHT),
    ]
}
