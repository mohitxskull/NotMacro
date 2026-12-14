//! Built-in sound-kind ids used by [`Audio::play_sfx`].
//!
//! These are **engine defaults**, not game semantics: a game is free to pass
//! any `u8` of its own choosing. Kinds outside this table fall back to
//! [`BLIP`] so unknown ids are always audible rather than silent.
//!
//! [`Audio::play_sfx`]: crate::audio::Audio::play_sfx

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
