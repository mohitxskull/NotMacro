use super::{
    attenuation, clamp_ambient, light_contribution, max_light_for, sample_lights, PointLight,
    MAX_LIGHT,
};
use crate::resources::RenderTargetFormat;

fn lamp(x: f32) -> PointLight {
    PointLight::new([x, 0.0], 10.0, [1.0, 0.5, 0.25], 1.0)
}

#[test]
fn attenuation_peaks_at_the_centre_and_vanishes_at_the_radius() {
    assert_eq!(attenuation(0.0, 10.0, 2.0), 2.0);
    assert_eq!(attenuation(10.0, 10.0, 2.0), 0.0);
    assert_eq!(attenuation(25.0, 10.0, 2.0), 0.0);
}

#[test]
fn attenuation_is_monotonically_decreasing() {
    let mut previous = attenuation(0.0, 10.0, 1.0);
    let mut distance = 0.5;
    while distance <= 10.0 {
        let current = attenuation(distance, 10.0, 1.0);
        assert!(current <= previous + 1e-6, "rose at {distance}");
        previous = current;
        distance += 0.5;
    }
}

#[test]
fn attenuation_rejects_degenerate_inputs() {
    assert_eq!(attenuation(1.0, 0.0, 1.0), 0.0);
    assert_eq!(attenuation(1.0, -3.0, 1.0), 0.0);
    assert_eq!(attenuation(1.0, 10.0, 0.0), 0.0);
    assert_eq!(attenuation(f32::NAN, 10.0, 1.0), 0.0);
    assert_eq!(attenuation(1.0, f32::INFINITY, 1.0), 0.0);
}

#[test]
fn ambient_is_clamped_and_sanitized() {
    assert_eq!(clamp_ambient([0.5, 1.5, -2.0]), [0.5, 1.0, 0.0]);
    assert_eq!(
        clamp_ambient([f32::NAN, f32::INFINITY, f32::NEG_INFINITY]),
        [0.0, 1.0, 0.0]
    );
}

#[test]
fn light_contribution_scales_with_colour_and_falloff() {
    let light = lamp(0.0);
    let centre = light_contribution(&light, [0.0, 0.0]);
    assert!((centre[0] - 1.0).abs() < 1e-6);
    assert!((centre[1] - 0.5).abs() < 1e-6);
    assert!((centre[2] - 0.25).abs() < 1e-6);

    let edge = light_contribution(&light, [20.0, 0.0]);
    assert_eq!(edge, [0.0; 3]);
}

#[test]
fn accumulation_is_additive() {
    let lights = [lamp(0.0), lamp(0.0)];
    let sum = sample_lights([0.0; 3], [0.0, 0.0], &lights);
    let single = sample_lights([0.0; 3], [0.0, 0.0], &[lamp(0.0)]);
    assert!((sum[0] - 2.0 * single[0]).abs() < 1e-6);
    assert!((sum[1] - 2.0 * single[1]).abs() < 1e-6);
}

#[test]
fn accumulation_is_order_independent() {
    let lights = [lamp(-3.0), lamp(2.0), lamp(7.0)];
    let forward = sample_lights([0.1, 0.2, 0.3], [0.0, 0.0], &lights);
    let reversed = sample_lights(
        [0.1, 0.2, 0.3],
        [0.0, 0.0],
        &[lights[2], lights[1], lights[0]],
    );
    for channel in 0..3 {
        assert!((forward[channel] - reversed[channel]).abs() < 1e-6);
    }
}

#[test]
fn accumulation_clamps_to_the_maximum() {
    let lights = vec![lamp(0.0); 32];
    let sum = sample_lights([1.0; 3], [0.0, 0.0], &lights);
    for channel in sum {
        assert!(channel <= MAX_LIGHT);
    }
    assert_eq!(sum[0], MAX_LIGHT);
}

#[test]
fn max_light_follows_the_allocated_format() {
    // The CPU mirror's ceiling must match what the GPU target can store.
    assert_eq!(max_light_for(RenderTargetFormat::Rgba16F), MAX_LIGHT);
    assert_eq!(max_light_for(RenderTargetFormat::Rgba8), 1.0);
}

#[test]
fn ambient_survives_with_no_lights() {
    assert_eq!(
        sample_lights([0.2, 0.4, 0.6], [5.0, 5.0], &[]),
        [0.2, 0.4, 0.6]
    );
}
