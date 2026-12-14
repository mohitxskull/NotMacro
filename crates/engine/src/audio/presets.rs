//! Built-in sound-kind ids and the one-shot voice presets they map to.

use super::synth::Waveform;

/// Built-in sound-kind ids used by [`Audio::play_sfx`].
///
/// These are **engine defaults**, not game semantics: a game is free to pass
/// any `u8` of its own choosing. Kinds outside this table fall back to
/// [`sfx::BLIP`] so unknown ids are always audible rather than silent.
///
/// [`Audio::play_sfx`]: crate::audio::Audio::play_sfx
pub mod sfx {
    /// Short, bright descending zap (square wave, high → low).
    pub const ZAP: u8 = 0;
    /// Weighty low impact with a noise crack (saw + noise layers).
    pub const IMPACT: u8 = 1;
    /// Noisy burst with a low thump underneath.
    pub const BURST: u8 = 2;
    /// Short rising acknowledgement blip (sine).
    pub const BLIP: u8 = 3;
    /// Descending, fading tone.
    pub const FALLING: u8 = 4;
}

/// Importance scale for sounds competing for the fixed voice pool.
///
/// When all [`MAX_VOICES`] voices are busy, a new sound may only steal a voice
/// whose effective priority is **not higher** than its own. Importance always
/// dominates distance, so a UI sound is never stolen to make room for a world
/// sound, however far away the UI sound is. Within one importance level,
/// proximity to the listener decides (nearer voices are harder to steal).
///
/// [`MAX_VOICES`]: super::voice::MAX_VOICES
pub mod priority {
    /// Background ambience: the easiest sounds to steal.
    pub const AMBIENT: u8 = 0;
    /// Ordinary world sound effects (the default for [`Audio::play_sfx`]).
    ///
    /// [`Audio::play_sfx`]: crate::audio::Audio::play_sfx
    pub const WORLD: u8 = 1;
    /// UI feedback and other must-hear sounds.
    pub const CRITICAL: u8 = 2;

    /// Highest defined level; larger values are clamped to this.
    pub const MAX: u8 = CRITICAL;

    /// Priority used by [`Audio::play_sfx`] when none is given.
    ///
    /// [`Audio::play_sfx`]: crate::audio::Audio::play_sfx
    pub const DEFAULT: u8 = WORLD;
}

/// Immutable description of a one-shot sound, applied when a voice is triggered.
#[derive(Clone, Copy)]
pub(super) struct VoicePreset {
    pub(super) waveform: Waveform,
    pub(super) freq_start: f32,
    pub(super) freq_end: f32,
    /// Seconds over which the pitch sweeps from `freq_start` to `freq_end`.
    pub(super) sweep_secs: f32,
    pub(super) attack: f32,
    pub(super) decay: f32,
    pub(super) sustain: f32,
    /// Seconds to hold at the sustain level before releasing.
    pub(super) hold: f32,
    pub(super) release: f32,
    /// Per-voice gain before spatial attenuation.
    pub(super) gain: f32,
}

impl VoicePreset {
    /// Short, bright descending zap.
    pub(super) fn zap() -> Self {
        Self {
            waveform: Waveform::Square,
            freq_start: 880.0,
            freq_end: 220.0,
            sweep_secs: 0.08,
            attack: 0.002,
            decay: 0.06,
            sustain: 0.0,
            hold: 0.0,
            release: 0.04,
            gain: 0.28,
        }
    }

    /// Weighty low impact: a saw body plus a short noise crack.
    pub(super) fn impact() -> Self {
        Self {
            waveform: Waveform::Saw,
            freq_start: 110.0,
            freq_end: 55.0,
            sweep_secs: 0.18,
            attack: 0.004,
            decay: 0.20,
            sustain: 0.18,
            hold: 0.02,
            release: 0.30,
            gain: 0.45,
        }
    }

    pub(super) fn impact_noise() -> Self {
        Self {
            waveform: Waveform::Noise,
            freq_start: 0.0,
            freq_end: 0.0,
            sweep_secs: 1.0,
            attack: 0.001,
            decay: 0.09,
            sustain: 0.0,
            hold: 0.0,
            release: 0.10,
            gain: 0.24,
        }
    }

    /// Noisy burst with a low thump underneath.
    pub(super) fn burst_noise() -> Self {
        Self {
            waveform: Waveform::Noise,
            freq_start: 0.0,
            freq_end: 0.0,
            sweep_secs: 1.0,
            attack: 0.003,
            decay: 0.35,
            sustain: 0.08,
            hold: 0.03,
            release: 0.45,
            gain: 0.40,
        }
    }

    pub(super) fn burst_thump() -> Self {
        Self {
            waveform: Waveform::Sine,
            freq_start: 90.0,
            freq_end: 35.0,
            sweep_secs: 0.30,
            attack: 0.004,
            decay: 0.28,
            sustain: 0.0,
            hold: 0.0,
            release: 0.22,
            gain: 0.40,
        }
    }

    /// Short rising acknowledgement blip.
    pub(super) fn blip() -> Self {
        Self {
            waveform: Waveform::Sine,
            freq_start: 880.0,
            freq_end: 1320.0,
            sweep_secs: 0.06,
            attack: 0.002,
            decay: 0.04,
            sustain: 0.0,
            hold: 0.0,
            release: 0.03,
            gain: 0.22,
        }
    }

    /// Descending, fading tone.
    pub(super) fn falling() -> Self {
        Self {
            waveform: Waveform::Saw,
            freq_start: 320.0,
            freq_end: 80.0,
            sweep_secs: 0.25,
            attack: 0.005,
            decay: 0.20,
            sustain: 0.0,
            hold: 0.0,
            release: 0.18,
            gain: 0.32,
        }
    }
}
