//! Oscillator waveforms, envelope stages and their sample-level maths.

/// Oscillator waveform used by a voice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Waveform {
    /// Smooth sine tone.
    Sine,
    /// Bright square tone (zaps, blips).
    Square,
    /// Buzzy sawtooth (impacts, falling tones).
    Saw,
    /// Deterministic white noise (bursts, impact cracks).
    Noise,
}

/// Stage of a voice's ADSR envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EnvStage {
    Attack,
    Decay,
    Sustain,
    Release,
    Done,
}

/// Convert a duration in seconds to a whole number of samples at `sample_rate`.
pub(crate) fn secs_to_samples(secs: f32, sample_rate: f32) -> u32 {
    if secs <= 0.0 {
        0
    } else {
        (secs * sample_rate).round().max(1.0) as u32
    }
}

/// Evaluate one oscillator sample at `phase` (in `0..1`).
///
/// `noise` is a fresh white-noise value supplied by the engine so noise voices
/// stay free of any RNG state of their own.
pub(crate) fn oscillate(waveform: Waveform, phase: f32, noise: f32) -> f32 {
    match waveform {
        Waveform::Sine => (phase * std::f32::consts::TAU).sin(),
        Waveform::Square => {
            if phase < 0.5 {
                1.0
            } else {
                -1.0
            }
        }
        Waveform::Saw => 2.0 * phase - 1.0,
        Waveform::Noise => noise,
    }
}
