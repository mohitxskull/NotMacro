//! Oscillators, envelope timing, and the callback-owned [`SynthEngine`].
//!
//! # Layout
//!
//! - `engine`: [`SynthEngine`] construction, voice allocation and event handling.
//! - `oscillators`: [`Waveform`], [`EnvStage`] and the sample-level maths.
//! - `render`: the per-sample stereo mixdown of one callback block.

use std::sync::atomic::AtomicU32;
use std::sync::Arc;

use super::bus::{SharedBusGains, BUS_COUNT};
use super::spatial::ECHO_LEN;
use super::voice::{Voice, MAX_VOICES};

mod engine;
mod oscillators;
mod render;

#[cfg(test)]
mod tests;

pub(super) use oscillators::{oscillate, secs_to_samples, EnvStage, Waveform};

/// The synth owned by the cpal data callback. It holds all mutable state
/// required to render audio; the callback itself only calls
/// [`SynthEngine::drain_events`] and [`SynthEngine::render_frame`].
pub(super) struct SynthEngine {
    voices: [Voice; MAX_VOICES],
    sample_rate: f32,
    channels: usize,
    /// xorshift32 state for deterministic white noise (no allocation, no `rand`).
    rng: u32,
    /// Stereo feedback delay lines for the short echo.
    echo_l: [f32; ECHO_LEN],
    echo_r: [f32; ECHO_LEN],
    echo_idx: usize,
    /// Last listener position priorities were computed against. Cached so
    /// priorities are only recomputed when the listener actually moves.
    listener_x: f32,
    listener_y: f32,
    /// Per-bus gains shared with the game thread.
    bus_gains: Arc<SharedBusGains>,
    /// Ambience on/off flag shared with the game thread (`0`/`1`).
    ambience_enabled: Arc<AtomicU32>,
    /// Bus gains read once per callback block.
    bus_snapshot: [f32; BUS_COUNT],
    /// Smoothed ambience enable target (`0.0`/`1.0`) for this block.
    ambience_target: f32,
    /// Current smoothed ambience level, avoiding clicks on toggle.
    ambience_level: f32,
    /// Phase of the low ambience drone.
    ambience_phase: f32,
    /// Low-pass state for the ambience noise bed.
    ambience_noise: f32,
    /// Effective `Ambient` bus gain for this block.
    ambient_gain: f32,
}
