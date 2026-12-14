#![allow(deprecated)]

use super::shaders::level_size;
use super::{
    bright_pass, grade_color, luminance, tone_map, vignette_factor, PostEffect, PostSettings,
};

#[test]
fn effect_codes_are_distinct() {
    let codes = [
        PostEffect::None.code(),
        PostEffect::Tint([1.0; 4]).code(),
        PostEffect::Vignette { strength: 0.5 }.code(),
        PostEffect::PaletteSwap {
            from: [0.0; 3],
            to: [1.0; 3],
        }
        .code(),
    ];
    for (i, a) in codes.iter().enumerate() {
        for b in &codes[i + 1..] {
            assert_ne!(a, b);
        }
    }
}

#[test]
fn default_effect_is_none() {
    assert_eq!(PostEffect::default(), PostEffect::None);
}

#[test]
fn default_settings_are_already_sanitized() {
    let defaults = PostSettings::default();
    assert_eq!(defaults.sanitized(), defaults);
}

#[test]
fn sanitize_clamps_out_of_range_settings() {
    let settings = PostSettings::default()
        .with_exposure(100.0)
        .with_bloom_threshold(-1.0)
        .with_bloom_strength(9.0)
        .with_saturation(5.0)
        .with_contrast(-2.0)
        .with_vignette(2.0)
        .with_grade([3.0, -1.0, 1.5])
        .sanitized();
    assert_eq!(settings.exposure(), 8.0);
    assert_eq!(settings.bloom_threshold(), 0.0);
    assert_eq!(settings.bloom_strength(), 4.0);
    assert_eq!(settings.saturation(), 2.0);
    assert_eq!(settings.contrast(), 0.0);
    assert_eq!(settings.vignette(), 1.0);
    assert_eq!(settings.grade(), [2.0, 0.0, 1.5]);
}

#[test]
fn sanitize_replaces_non_finite_settings() {
    let settings = PostSettings::default()
        .with_exposure(f32::NAN)
        .with_bloom_threshold(f32::INFINITY)
        .with_grade([f32::NEG_INFINITY, f32::NAN, 1.0])
        .sanitized();
    assert!(settings.exposure().is_finite());
    assert!(settings.bloom_threshold().is_finite());
    assert!(settings.grade()[0].is_finite());
    assert!(settings.grade()[1].is_finite());
    assert_eq!(settings.grade()[2], 1.0);
}

#[test]
fn bright_pass_keeps_only_luminance_above_threshold() {
    // Below the threshold nothing survives.
    assert_eq!(bright_pass([0.2, 0.2, 0.2], 0.5), [0.0; 3]);
    // Above it, the extracted colour still has the source hue.
    let extracted = bright_pass([1.0, 0.5, 0.25], 0.4);
    assert!(extracted[0] > extracted[1]);
    assert!(extracted[1] > extracted[2]);
    assert!(extracted[0] > 0.0);
}

#[test]
fn bright_pass_preserves_luminance_above_threshold() {
    let source = [0.8, 0.4, 0.2];
    let threshold = 0.2;
    let extracted = bright_pass(source, threshold);
    let expected = luminance(source) - threshold;
    assert!((luminance(extracted) - expected).abs() < 1e-5);
}

#[test]
fn tone_map_is_monotonic_and_bounded() {
    let low = tone_map([0.1, 0.1, 0.1], 1.0)[0];
    let mid = tone_map([0.5, 0.5, 0.5], 1.0)[0];
    let high = tone_map([100.0, 100.0, 100.0], 1.0)[0];
    assert!(low < mid && mid < high);
    assert!(high < 1.0);
    assert_eq!(tone_map([0.0; 3], 1.0), [0.0; 3]);
}

#[test]
fn tone_map_exposure_brightens() {
    let dim = tone_map([0.25; 3], 1.0)[0];
    let bright = tone_map([0.25; 3], 2.0)[0];
    assert!(bright > dim);
}

#[test]
fn grade_identity_is_a_no_op() {
    let source = [0.3, 0.6, 0.9];
    let graded = grade_color(source, [1.0; 3], 1.0, 1.0);
    for channel in 0..3 {
        assert!((graded[channel] - source[channel]).abs() < 1e-6);
    }
}

#[test]
fn zero_saturation_collapses_to_luminance() {
    let source = [0.8, 0.2, 0.4];
    let graded = grade_color(source, [1.0; 3], 0.0, 1.0);
    let luma = luminance(source);
    for channel in graded {
        assert!((channel - luma).abs() < 1e-6);
    }
}

#[test]
fn contrast_pivots_around_mid_grey() {
    let mid = grade_color([0.5; 3], [1.0; 3], 1.0, 1.5);
    for channel in mid {
        assert!((channel - 0.5).abs() < 1e-6);
    }
    let dark = grade_color([0.25; 3], [1.0; 3], 1.0, 2.0)[0];
    assert!(dark < 0.25);
}

#[test]
fn vignette_is_clear_in_the_centre_and_darkens_corners() {
    let aspect = 16.0 / 9.0;
    let centre = vignette_factor([0.5, 0.5], aspect, 1.0);
    let corner = vignette_factor([0.0, 0.0], aspect, 1.0);
    assert!((centre - 1.0).abs() < 1e-6);
    assert!(corner < centre);
    // Zero amount never darkens.
    assert_eq!(vignette_factor([0.0, 0.0], aspect, 0.0), 1.0);
}

#[test]
fn bloom_levels_halve_and_clamp_to_one() {
    assert_eq!(level_size(800, 600, 0), (400, 300));
    assert_eq!(level_size(800, 600, 1), (200, 150));
    assert_eq!(level_size(1, 1, 0), (1, 1));
    assert_eq!(level_size(3, 3, 1), (1, 1));
}
