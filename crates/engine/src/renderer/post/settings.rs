//! Tunable post-processing parameters and the legacy single-effect overlay.

/// A built-in post-processing effect.
///
/// The multi-pass chain always runs; an effect here is a legacy overlay
/// applied to the final composite. [`PostEffect::None`] applies no overlay
/// (the chain's [`PostSettings`] still drive the image).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum PostEffect {
    /// No legacy overlay; use the [`PostSettings`] chain as-is.
    #[default]
    None,
    /// Multiply the final image by an RGBA colour.
    Tint([f32; 4]),
    /// Darken towards the screen corners. `strength` is clamped to `0..=1`.
    Vignette { strength: f32 },
    /// Remap the final luminance from `from` (dark) to `to` (bright).
    PaletteSwap { from: [f32; 3], to: [f32; 3] },
}

impl PostEffect {
    /// Integer code understood by the composite shader.
    pub(super) fn code(self) -> i32 {
        match self {
            PostEffect::None => 0,
            PostEffect::Tint(_) => 1,
            PostEffect::Vignette { .. } => 2,
            PostEffect::PaletteSwap { .. } => 3,
        }
    }
}

/// Tunable parameters of the post-processing chain.
///
/// All fields are clamped to a usable range by [`PostSettings::sanitized`],
/// which [`PostProcess::set_settings`] applies. The defaults are deliberately
/// gentle: a small bloom, neutral exposure/grade and a light vignette.
///
/// [`PostProcess::set_settings`]: super::PostProcess::set_settings
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PostSettings {
    /// Linear exposure applied before tone mapping (`0..=8`).
    pub exposure: f32,
    /// Luminance above which pixels contribute to bloom (`0..=4`).
    pub bloom_threshold: f32,
    /// How strongly the blurred bloom is added back (`0..=4`).
    pub bloom_strength: f32,
    /// Colour saturation, `0` is greyscale, `1` is unchanged (`0..=2`).
    pub saturation: f32,
    /// Contrast around mid-grey, `1` is unchanged (`0..=2`).
    pub contrast: f32,
    /// Vignette amount, `0` is off and `1` fully darkens the corners (`0..=1`).
    pub vignette: f32,
    /// Per-channel gain applied before saturation/contrast (`0..=2` each).
    pub grade: [f32; 3],
}

impl Default for PostSettings {
    fn default() -> Self {
        Self {
            exposure: 1.0,
            bloom_threshold: 0.85,
            bloom_strength: 0.6,
            saturation: 1.0,
            contrast: 1.0,
            vignette: 0.25,
            grade: [1.0, 1.0, 1.0],
        }
    }
}

/// A finite value, or `fallback` when it is NaN/infinite.
fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

impl PostSettings {
    /// Return a copy with every field finite and clamped to its valid range.
    pub fn sanitized(self) -> Self {
        let defaults = PostSettings::default();
        Self {
            exposure: finite_or(self.exposure, defaults.exposure).clamp(0.0, 8.0),
            bloom_threshold: finite_or(self.bloom_threshold, defaults.bloom_threshold)
                .clamp(0.0, 4.0),
            bloom_strength: finite_or(self.bloom_strength, defaults.bloom_strength).clamp(0.0, 4.0),
            saturation: finite_or(self.saturation, defaults.saturation).clamp(0.0, 2.0),
            contrast: finite_or(self.contrast, defaults.contrast).clamp(0.0, 2.0),
            vignette: finite_or(self.vignette, defaults.vignette).clamp(0.0, 1.0),
            grade: [
                finite_or(self.grade[0], defaults.grade[0]).clamp(0.0, 2.0),
                finite_or(self.grade[1], defaults.grade[1]).clamp(0.0, 2.0),
                finite_or(self.grade[2], defaults.grade[2]).clamp(0.0, 2.0),
            ],
        }
    }
}
