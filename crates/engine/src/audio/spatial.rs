//! Spatialisation, echo, and mixing helpers shared by the synth engine.

/// Length of the feedback delay line used for the short echo, in frames.
/// At 48 kHz this is roughly 43 ms — enough to add body to impacts/bursts.
pub(super) const ECHO_LEN: usize = 2048;

/// World-distance (in the same units as game positions) at which a sound is
/// perceived at roughly half volume.
pub(super) const REF_DIST: f32 = 10.0;

/// Horizontal world-distance that maps to full left/right panning.
pub(super) const PAN_SPREAD: f32 = 18.0;

/// Smooth inverse-square attenuation, capped at 1.0 for near sounds.
pub(super) fn distance_gain(dist_sq: f32) -> f32 {
    1.0 / (1.0 + dist_sq / (REF_DIST * REF_DIST))
}

/// Per-channel gains for a sound offset horizontally by `dx`.
///
/// Mono output ignores panning and keeps only distance attenuation; stereo uses
/// equal-power panning so perceived loudness stays constant across the field.
pub(super) fn stereo_gains(dx: f32, volume: f32, mono: bool) -> (f32, f32) {
    if mono {
        (volume, volume)
    } else {
        let pan = (dx / PAN_SPREAD).clamp(-1.0, 1.0);
        let theta = (pan + 1.0) * std::f32::consts::FRAC_PI_4;
        (volume * theta.cos(), volume * theta.sin())
    }
}

/// Tanh soft clip: bounded, smooth, and cheap enough per sample.
#[inline]
pub(super) fn soft_clip(x: f32) -> f32 {
    x.tanh()
}
