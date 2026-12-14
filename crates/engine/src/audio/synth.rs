//! Oscillators, envelope timing, and the callback-owned [`SynthEngine`].

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use super::bus::{effective_gain, SharedBusGains, BUS_COUNT};
use super::effects::{soft_clip, ECHO_LEN};
use super::presets::VoicePreset;
use super::sfx;
use super::voice::{effective_priority, select_voice, Voice, VoiceChoice, VoiceSlot, MAX_VOICES};
use super::{AudioBus, AudioEvent};

/// Oscillator waveform used by a voice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Waveform {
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
pub(super) enum EnvStage {
    Attack,
    Decay,
    Sustain,
    Release,
    Done,
}

/// Convert a duration in seconds to a whole number of samples at `sample_rate`.
pub(super) fn secs_to_samples(secs: f32, sample_rate: f32) -> u32 {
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
pub(super) fn oscillate(waveform: Waveform, phase: f32, noise: f32) -> f32 {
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

/// Listener position used for spatial priority and stereo panning.
#[derive(Clone, Copy)]
struct Listener {
    x: f32,
    y: f32,
}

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

impl SynthEngine {
    pub(super) fn new(
        sample_rate: f32,
        channels: usize,
        bus_gains: Arc<SharedBusGains>,
        ambience_enabled: Arc<AtomicU32>,
    ) -> Self {
        Self {
            voices: core::array::from_fn(|_| Voice::new()),
            sample_rate: sample_rate.max(1.0),
            channels: channels.max(1),
            rng: 0x9E37_79B9,
            echo_l: [0.0; ECHO_LEN],
            echo_r: [0.0; ECHO_LEN],
            echo_idx: 0,
            listener_x: 0.0,
            listener_y: 0.0,
            bus_gains,
            ambience_enabled,
            bus_snapshot: [1.0; BUS_COUNT],
            ambience_target: 0.0,
            ambience_level: 0.0,
            ambience_phase: 0.0,
            ambience_noise: 0.0,
            ambient_gain: 1.0,
        }
    }

    /// Pick a voice for an incoming sound of `incoming_priority`.
    ///
    /// Prefers a free slot; otherwise steals the lowest-priority voice that is
    /// no more important than the incoming sound (see [`select_voice`]). The
    /// slot snapshot lives on the stack, so the callback still never allocates.
    fn allocate_voice(&mut self, incoming_priority: u32) -> Option<&mut Voice> {
        let mut slots = [VoiceSlot {
            active: false,
            priority: 0,
            age: 0,
        }; MAX_VOICES];
        for (slot, voice) in slots.iter_mut().zip(self.voices.iter()) {
            *slot = VoiceSlot {
                active: voice.active,
                priority: voice.priority,
                age: voice.age,
            };
        }
        match select_voice(&slots, incoming_priority) {
            VoiceChoice::Play(index) => Some(&mut self.voices[index]),
            VoiceChoice::Drop => None,
        }
    }

    /// Recompute every active voice's cached priority for a new listener
    /// position. Only runs when the listener actually moved.
    fn refresh_priorities(&mut self) {
        let lx = self.listener_x;
        let ly = self.listener_y;
        for voice in &mut self.voices {
            if voice.active {
                voice.refresh_priority(lx, ly);
            }
        }
    }

    /// Cache the listener position and refresh priorities if it changed.
    fn update_listener(&mut self, listener_x: f32, listener_y: f32) {
        if listener_x != self.listener_x || listener_y != self.listener_y {
            self.listener_x = listener_x;
            self.listener_y = listener_y;
            self.refresh_priorities();
        }
    }

    /// Prepare one callback block.
    ///
    /// Bus gains are read once, the ambience target is latched, and every
    /// active voice caches its distance gain, stereo pan and bus gain. The
    /// per-sample renderer then only multiplies by those cached values, so the
    /// expensive spatial maths runs once per block instead of once per sample.
    pub(super) fn begin_block(&mut self, listener_x: f32, listener_y: f32) {
        self.update_listener(listener_x, listener_y);
        self.bus_snapshot = self.bus_gains.snapshot();
        self.ambience_target = if self.ambience_enabled.load(Ordering::Relaxed) != 0 {
            1.0
        } else {
            0.0
        };
        self.ambient_gain = effective_gain(&self.bus_snapshot, AudioBus::Ambient);

        let mono = self.channels == 1;
        for voice in &mut self.voices {
            if voice.active {
                let dx = voice.x - listener_x;
                let dy = voice.y - listener_y;
                let bus_gain = effective_gain(&self.bus_snapshot, voice.bus);
                voice.cache_gains(dx, dy, mono, bus_gain);
            }
        }
    }

    /// Drain all currently queued events without blocking.
    pub(super) fn drain_events(
        &mut self,
        rx: &std::sync::mpsc::Receiver<AudioEvent>,
        listener_x: f32,
        listener_y: f32,
    ) {
        self.update_listener(listener_x, listener_y);
        // Empty or Disconnected both mean "nothing more to do now".
        while let Ok(event) = rx.try_recv() {
            self.play_event(event, listener_x, listener_y);
        }
    }

    /// Trigger `preset` for an event, if the pool has room for its priority.
    fn trigger_event(
        &mut self,
        preset: VoicePreset,
        x: f32,
        y: f32,
        importance: u8,
        bus: AudioBus,
        listener: Listener,
    ) {
        let dx = x - listener.x;
        let dy = y - listener.y;
        let incoming = effective_priority(importance, dx * dx + dy * dy);
        let sample_rate = self.sample_rate;
        if let Some(voice) = self.allocate_voice(incoming) {
            voice.trigger(preset, sample_rate, x, y, importance, bus);
            voice.refresh_priority(listener.x, listener.y);
        }
    }

    /// Turn one sound event into one or more voices based on its kind id.
    /// Unknown ids fall back to the generic blip.
    fn play_event(&mut self, event: AudioEvent, listener_x: f32, listener_y: f32) {
        let AudioEvent {
            x,
            y,
            kind,
            priority,
            bus,
        } = event;
        let listener = Listener {
            x: listener_x,
            y: listener_y,
        };
        match kind {
            sfx::ZAP => {
                self.trigger_event(VoicePreset::zap(), x, y, priority, bus, listener);
            }
            sfx::IMPACT => {
                self.trigger_event(VoicePreset::impact(), x, y, priority, bus, listener);
                // A short noise layer gives the impact its crack.
                self.trigger_event(VoicePreset::impact_noise(), x, y, priority, bus, listener);
            }
            sfx::BURST => {
                self.trigger_event(VoicePreset::burst_noise(), x, y, priority, bus, listener);
                self.trigger_event(VoicePreset::burst_thump(), x, y, priority, bus, listener);
            }
            sfx::FALLING => {
                self.trigger_event(VoicePreset::falling(), x, y, priority, bus, listener);
            }
            // `sfx::BLIP` and every unrecognised id use the same safe default.
            _ => {
                self.trigger_event(VoicePreset::blip(), x, y, priority, bus, listener);
            }
        }
    }

    /// Render one stereo frame (one sample per channel) and return `(left, right)`.
    ///
    /// [`SynthEngine::begin_block`] must have cached this block's per-voice and
    /// per-bus gains first; this loop only reads those cached values.
    pub(super) fn render_frame(&mut self) -> (f32, f32) {
        let mut rng = self.rng;
        let mut mix_l = 0.0f32;
        let mut mix_r = 0.0f32;

        for voice in &mut self.voices {
            // xorshift32 — deterministic white noise, no allocation.
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            let noise = if rng == 0 {
                0.0
            } else {
                (rng as f32 / u32::MAX as f32) * 2.0 - 1.0
            };

            if !voice.active {
                continue;
            }
            let sample = voice.tick(noise);
            if sample == 0.0 {
                continue;
            }

            // Distance gain, pan and bus gain were all cached in `begin_block`.
            mix_l += sample * voice.left_gain;
            mix_r += sample * voice.right_gain;
        }

        // Procedural ambience bed: a low drone plus a filtered noise wash.
        // Steady state is smoothed toward the per-block target so toggling
        // `set_ambience` never clicks.
        let smoothing = (1.0 / (self.sample_rate * 0.5)).clamp(0.0, 1.0);
        self.ambience_level += (self.ambience_target - self.ambience_level) * smoothing;
        // Always consume one noise sample so voice noise stays deterministic.
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        let ambience_noise = if rng == 0 {
            0.0
        } else {
            (rng as f32 / u32::MAX as f32) * 2.0 - 1.0
        };
        if self.ambience_level > 1e-5 {
            self.ambience_phase += 55.0 / self.sample_rate;
            if self.ambience_phase >= 1.0 {
                self.ambience_phase -= 1.0;
            }
            let tau = std::f32::consts::TAU;
            let drone = (self.ambience_phase * tau).sin() * 0.6
                + (self.ambience_phase * tau * 2.0).sin() * 0.25;
            // One-pole low pass turns white noise into a soft wind-like bed.
            self.ambience_noise += (ambience_noise - self.ambience_noise) * 0.0015;
            let bed = (drone * 0.10 + self.ambience_noise * 0.35) * self.ambience_level;
            mix_l += bed * self.ambient_gain;
            mix_r += bed * self.ambient_gain;
        }
        self.rng = rng;

        // Short feedback echo. The delay lines are pre-allocated in `new`, so
        // this is a fixed-size ring-buffer access — no allocation in the callback.
        let idx = self.echo_idx;
        let delayed_l = self.echo_l[idx];
        let delayed_r = self.echo_r[idx];
        const WET: f32 = 0.22;
        const FEEDBACK: f32 = 0.28;
        let out_l = mix_l + delayed_l * WET;
        let out_r = mix_r + delayed_r * WET;
        self.echo_l[idx] = mix_l + delayed_l * FEEDBACK;
        self.echo_r[idx] = mix_r + delayed_r * FEEDBACK;
        self.echo_idx = (idx + 1) % ECHO_LEN;

        // Gentle master gain plus a soft clip to keep integer/float formats safe.
        const MASTER: f32 = 0.8;
        (soft_clip(out_l * MASTER), soft_clip(out_r * MASTER))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::effects::{distance_gain, stereo_gains};

    fn engine_with(bus_gains: Arc<SharedBusGains>, ambience: Arc<AtomicU32>) -> SynthEngine {
        SynthEngine::new(48_000.0, 2, bus_gains, ambience)
    }

    fn engine() -> SynthEngine {
        engine_with(Arc::new(SharedBusGains::new()), Arc::new(AtomicU32::new(0)))
    }

    fn event(bus: AudioBus) -> AudioEvent {
        AudioEvent {
            x: 3.0,
            y: 4.0,
            kind: sfx::ZAP,
            priority: 1,
            bus,
        }
    }

    fn active_voice(engine: &SynthEngine) -> &Voice {
        engine
            .voices
            .iter()
            .find(|voice| voice.active)
            .expect("an active voice")
    }

    #[test]
    fn block_gain_matches_per_sample_reference() {
        let mut engine = engine();
        engine.play_event(event(AudioBus::Sfx), 0.0, 0.0);
        engine.begin_block(0.0, 0.0);

        let voice = active_voice(&engine);
        let (dx, dy) = (voice.x, voice.y);
        let volume = distance_gain(dx * dx + dy * dy);
        let (expected_l, expected_r) = stereo_gains(dx, volume, false);

        assert!((voice.left_gain - expected_l).abs() < 1e-6);
        assert!((voice.right_gain - expected_r).abs() < 1e-6);

        // The per-sample reference is the same function evaluated every sample;
        // inside one block the cached values are exactly it.
        for _ in 0..64 {
            let volume = distance_gain(dx * dx + dy * dy);
            let (left, right) = stereo_gains(dx, volume, false);
            assert_eq!(voice.left_gain, left);
            assert_eq!(voice.right_gain, right);
        }
    }

    #[test]
    fn bus_gain_changes_apply_at_the_next_block() {
        let shared = Arc::new(SharedBusGains::new());
        let mut engine = engine_with(Arc::clone(&shared), Arc::new(AtomicU32::new(0)));
        engine.play_event(event(AudioBus::Sfx), 0.0, 0.0);
        engine.begin_block(0.0, 0.0);
        let before = active_voice(&engine).left_gain;

        shared.set(AudioBus::Sfx, 0.5);
        // Still the cached value from the current block.
        assert_eq!(active_voice(&engine).left_gain, before);

        engine.begin_block(0.0, 0.0);
        let after = active_voice(&engine).left_gain;
        assert!((after - before * 0.5).abs() < 1e-6);
    }

    #[test]
    fn master_gain_scales_voice_output() {
        let shared = Arc::new(SharedBusGains::new());
        let mut engine = engine_with(Arc::clone(&shared), Arc::new(AtomicU32::new(0)));
        engine.play_event(event(AudioBus::Sfx), 0.0, 0.0);
        engine.begin_block(0.0, 0.0);
        let before = active_voice(&engine).left_gain;

        shared.set(AudioBus::Master, 0.25);
        engine.begin_block(0.0, 0.0);
        let after = active_voice(&engine).left_gain;
        assert!((after - before * 0.25).abs() < 1e-6);
    }

    #[test]
    fn bus_does_not_change_priority() {
        let mut sfx_engine = engine();
        sfx_engine.play_event(event(AudioBus::Sfx), 0.0, 0.0);
        let mut ui_engine = engine();
        ui_engine.play_event(event(AudioBus::Ui), 0.0, 0.0);

        assert_eq!(
            active_voice(&sfx_engine).priority,
            active_voice(&ui_engine).priority
        );
    }

    #[test]
    fn ambience_only_sounds_when_enabled() {
        let mut silent = engine();
        silent.begin_block(0.0, 0.0);
        let mut silent_energy = 0.0;
        for _ in 0..4_800 {
            let (left, right) = silent.render_frame();
            silent_energy += left.abs() + right.abs();
        }
        assert_eq!(silent_energy, 0.0);

        let mut ambient = engine_with(Arc::new(SharedBusGains::new()), Arc::new(AtomicU32::new(1)));
        ambient.begin_block(0.0, 0.0);
        let mut energy = 0.0;
        for _ in 0..4_800 {
            let (left, right) = ambient.render_frame();
            energy += left.abs() + right.abs();
        }
        assert!(energy > 0.0);
    }
}
