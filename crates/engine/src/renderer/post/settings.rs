//! Tunable post-processing parameters and the legacy single-effect overlay.

// The legacy overlay is deprecated but still implemented here.
#![allow(deprecated)]

/// A built-in post-processing effect.
///
/// The multi-pass chain always runs; an effect here is a legacy overlay
/// applied to the final composite. [`PostEffect::None`] applies no overlay
/// (the chain's [`PostSettings`] still drive the image).
///
/// Prefer configuring [`PostSettings`] and the multi-pass chain; this overlay
/// is kept only for backwards compatibility and will be removed.
#[deprecated(
    note = "configure PostSettings with the multi-pass chain instead; the single-effect overlay will be removed"
)]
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
    exposure: f32,
    bloom_threshold: f32,
    bloom_strength: f32,
    saturation: f32,
    contrast: f32,
    vignette: f32,
    grade: [f32; 3],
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
    /// Linear exposure applied before tone mapping (`0..=8`).
    pub fn exposure(&self) -> f32 {
        self.exposure
    }

    /// Luminance above which pixels contribute to bloom (`0..=4`).
    pub fn bloom_threshold(&self) -> f32 {
        self.bloom_threshold
    }

    /// How strongly the blurred bloom is added back (`0..=4`).
    pub fn bloom_strength(&self) -> f32 {
        self.bloom_strength
    }

    /// Colour saturation (`0` greyscale, `1` unchanged, `0..=2`).
    pub fn saturation(&self) -> f32 {
        self.saturation
    }

    /// Contrast around mid-grey (`1` unchanged, `0..=2`).
    pub fn contrast(&self) -> f32 {
        self.contrast
    }

    /// Vignette amount (`0` off, `1` fully dark corners, `0..=1`).
    pub fn vignette(&self) -> f32 {
        self.vignette
    }

    /// Per-channel gain applied before saturation/contrast (`0..=2` each).
    pub fn grade(&self) -> [f32; 3] {
        self.grade
    }

    /// Returns a copy with the vignette amount set (clamped by [`Self::sanitized`]).
    pub fn with_vignette(mut self, vignette: f32) -> Self {
        self.vignette = vignette;
        self
    }

    /// Returns a copy with the exposure set (clamped by [`Self::sanitized`]).
    pub fn with_exposure(mut self, exposure: f32) -> Self {
        self.exposure = exposure;
        self
    }

    /// Returns a copy with the bloom threshold set.
    pub fn with_bloom_threshold(mut self, bloom_threshold: f32) -> Self {
        self.bloom_threshold = bloom_threshold;
        self
    }

    /// Returns a copy with the bloom strength set.
    pub fn with_bloom_strength(mut self, bloom_strength: f32) -> Self {
        self.bloom_strength = bloom_strength;
        self
    }

    /// Returns a copy with the saturation set.
    pub fn with_saturation(mut self, saturation: f32) -> Self {
        self.saturation = saturation;
        self
    }

    /// Returns a copy with the contrast set.
    pub fn with_contrast(mut self, contrast: f32) -> Self {
        self.contrast = contrast;
        self
    }

    /// Returns a copy with the per-channel grade set.
    pub fn with_grade(mut self, grade: [f32; 3]) -> Self {
        self.grade = grade;
        self
    }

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
