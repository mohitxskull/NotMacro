//! A single synthesised voice and the fixed-size voice pool it lives in.

use super::effects::{distance_gain, stereo_gains};
use super::presets::VoicePreset;
use super::synth::{oscillate, secs_to_samples, EnvStage, Waveform};
use super::AudioBus;

/// Maximum number of simultaneous voices in the fixed-size voice pool.
/// The pool is a plain array so the audio callback never allocates.
pub(super) const MAX_VOICES: usize = 32;

/// Resolution of the proximity sub-priority within one importance level.
///
/// An effective priority is `importance * PRIORITY_SPAN + proximity`, where
/// `proximity` is in `0..PRIORITY_SPAN`. Because the span is larger than any
/// proximity value, every voice of a higher importance level outranks every
/// voice of a lower one regardless of distance.
const PRIORITY_SPAN: u32 = 1024;

/// Proximity sub-priority for a squared listener distance: near sounds score
/// high, far sounds approach zero. Reuses the same attenuation curve as the
/// renderer so "priority" and "audibility" agree.
fn proximity_priority(dist_sq: f32) -> u32 {
    let gain = distance_gain(dist_sq).clamp(0.0, 1.0);
    (gain * (PRIORITY_SPAN - 1) as f32) as u32
}

/// Effective priority of a voice: importance dominates, proximity breaks ties.
pub(super) fn effective_priority(importance: u8, dist_sq: f32) -> u32 {
    importance as u32 * PRIORITY_SPAN + proximity_priority(dist_sq)
}

/// Snapshot of one pool slot handed to [`select_voice`].
///
/// Kept as plain data so the stealing policy can be unit-tested without a
/// device, a listener, or a real [`Voice`].
#[derive(Clone, Copy, Debug)]
pub(super) struct VoiceSlot {
    pub(super) active: bool,
    pub(super) priority: u32,
    /// Samples alive; larger means older.
    pub(super) age: u32,
}

/// Outcome of [`select_voice`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum VoiceChoice {
    /// Use (trigger or steal) the voice at this slot index.
    Play(usize),
    /// Every voice is more important than the incoming sound; drop it.
    Drop,
}

/// Choose a slot for a new sound of `incoming_priority`.
///
/// Policy, in order:
/// 1. The lowest-index inactive slot, if any.
/// 2. Otherwise the active slot with the **lowest** priority among those whose
///    priority is `<= incoming_priority` (never steal something more
///    important).
/// 3. Ties break by **oldest age**, then by **lowest slot index**, so the
///    result is fully deterministic.
/// 4. If every active slot outranks the incoming sound, [`VoiceChoice::Drop`].
pub(super) fn select_voice(slots: &[VoiceSlot], incoming_priority: u32) -> VoiceChoice {
    for (index, slot) in slots.iter().enumerate() {
        if !slot.active {
            return VoiceChoice::Play(index);
        }
    }

    let mut best: Option<usize> = None;
    for (index, slot) in slots.iter().enumerate() {
        if !slot.active || slot.priority > incoming_priority {
            continue;
        }
        best = match best {
            None => Some(index),
            Some(current) => {
                let incumbent = &slots[current];
                let lower = slot.priority < incumbent.priority;
                let older = slot.priority == incumbent.priority && slot.age > incumbent.age;
                if lower || older {
                    Some(index)
                } else {
                    Some(current)
                }
            }
        };
    }

    match best {
        Some(index) => VoiceChoice::Play(index),
        None => VoiceChoice::Drop,
    }
}

/// A single synthesised one-shot voice. Lives inside the callback-owned
/// [`super::synth::SynthEngine`]; it contains only plain data, never a heap
/// allocation.
#[derive(Clone)]
pub(super) struct Voice {
    pub(super) active: bool,
    waveform: Waveform,
    /// Oscillator phase in `0..1`.
    phase: f32,
    frequency: f32,
    frequency_end: f32,
    sweep_samples: u32,
    sample_rate: f32,

    stage: EnvStage,
    /// Samples elapsed in the current envelope stage.
    stage_samples: u32,
    /// Total number of samples this voice has been alive (used for pitch sweeps
    /// and for voice stealing).
    pub(super) age: u32,

    attack_samples: u32,
    decay_samples: u32,
    sustain_level: f32,
    hold_samples: u32,
    release_samples: u32,
    release_start: f32,

    /// World position of the sound, for panning/attenuation at render time.
    pub(super) x: f32,
    pub(super) y: f32,
    gain: f32,
    /// Mix destination for this voice.
    pub(super) bus: AudioBus,
    /// Per-block cached left/right output gain (distance × pan × bus gain).
    pub(super) left_gain: f32,
    pub(super) right_gain: f32,

    /// Caller-supplied importance on the [`super::priority`] scale.
    base_priority: u8,
    /// Cached effective priority (importance + proximity), refreshed whenever
    /// the listener moves. Used by the voice-stealing policy.
    pub(super) priority: u32,
}

impl Voice {
    pub(super) fn new() -> Self {
        Self {
            active: false,
            waveform: Waveform::Sine,
            phase: 0.0,
            frequency: 0.0,
            frequency_end: 0.0,
            sweep_samples: 1,
            sample_rate: 48_000.0,
            stage: EnvStage::Done,
            stage_samples: 0,
            age: 0,
            attack_samples: 0,
            decay_samples: 0,
            sustain_level: 0.0,
            hold_samples: 0,
            release_samples: 0,
            release_start: 0.0,
            x: 0.0,
            y: 0.0,
            gain: 1.0,
            bus: AudioBus::Sfx,
            left_gain: 0.0,
            right_gain: 0.0,
            base_priority: 0,
            priority: 0,
        }
    }

    /// Reset this voice and start playing `preset` at world position `(x, y)`.
    ///
    /// `importance` is the caller's priority level; call [`Voice::refresh_priority`]
    /// afterwards (with the listener position) to cache the effective priority
    /// used for stealing.
    pub(super) fn trigger(
        &mut self,
        preset: VoicePreset,
        sample_rate: f32,
        x: f32,
        y: f32,
        importance: u8,
        bus: AudioBus,
    ) {
        self.active = true;
        self.waveform = preset.waveform;
        self.phase = 0.0;
        self.frequency = preset.freq_start;
        self.frequency_end = preset.freq_end;
        self.sweep_samples = secs_to_samples(preset.sweep_secs, sample_rate);
        self.sample_rate = sample_rate.max(1.0);

        self.stage = EnvStage::Attack;
        self.stage_samples = 0;
        self.age = 0;
        self.attack_samples = secs_to_samples(preset.attack, sample_rate);
        self.decay_samples = secs_to_samples(preset.decay, sample_rate);
        self.sustain_level = preset.sustain.clamp(0.0, 1.0);
        self.hold_samples = secs_to_samples(preset.hold, sample_rate);
        self.release_samples = secs_to_samples(preset.release, sample_rate);
        self.release_start = 1.0;

        self.x = x;
        self.y = y;
        self.gain = preset.gain;
        self.bus = bus;
        self.left_gain = 0.0;
        self.right_gain = 0.0;
        self.base_priority = importance;
        self.priority = effective_priority(importance, 0.0);
    }

    /// Cache this voice's output gains for one callback block.
    ///
    /// Distance attenuation, equal-power pan and the bus gain are combined
    /// once here, so [`Voice::tick`] never repeats the spatial maths per sample.
    pub(super) fn cache_gains(&mut self, dx: f32, dy: f32, mono: bool, bus_gain: f32) {
        let volume = distance_gain(dx * dx + dy * dy) * bus_gain;
        let (left, right) = stereo_gains(dx, volume, mono);
        self.left_gain = left;
        self.right_gain = right;
    }

    /// Recompute the cached effective priority against a listener position.
    ///
    /// Cheap: one squared-distance comparison, no allocation, no lock. Called
    /// when the listener moves and right after the voice is triggered.
    pub(super) fn refresh_priority(&mut self, listener_x: f32, listener_y: f32) {
        let dx = self.x - listener_x;
        let dy = self.y - listener_y;
        self.priority = effective_priority(self.base_priority, dx * dx + dy * dy);
    }

    /// Advance the envelope and oscillator by exactly one sample.
    ///
    /// `noise` is a fresh white-noise value supplied by the engine so this
    /// function stays free of any RNG state of its own.
    /// Returns the raw (mono, un-panned) sample for this tick.
    pub(super) fn tick(&mut self, noise: f32) -> f32 {
        self.age += 1;

        let mut level: f32;
        loop {
            match self.stage {
                EnvStage::Attack => {
                    if self.attack_samples == 0 {
                        self.stage = EnvStage::Decay;
                        self.stage_samples = 0;
                        continue;
                    }
                    let t = (self.stage_samples as f32 / self.attack_samples as f32).min(1.0);
                    level = t;
                    self.stage_samples += 1;
                    if self.stage_samples >= self.attack_samples {
                        self.stage = EnvStage::Decay;
                        self.stage_samples = 0;
                    }
                    break;
                }
                EnvStage::Decay => {
                    if self.decay_samples == 0 {
                        self.stage = EnvStage::Sustain;
                        self.stage_samples = 0;
                        continue;
                    }
                    let t = (self.stage_samples as f32 / self.decay_samples as f32).min(1.0);
                    level = 1.0 - (1.0 - self.sustain_level) * t;
                    self.stage_samples += 1;
                    if self.stage_samples >= self.decay_samples {
                        self.stage = EnvStage::Sustain;
                        self.stage_samples = 0;
                    }
                    break;
                }
                EnvStage::Sustain => {
                    level = self.sustain_level;
                    self.stage_samples += 1;
                    if self.stage_samples >= self.hold_samples {
                        self.release_start = level;
                        self.stage = EnvStage::Release;
                        self.stage_samples = 0;
                    }
                    break;
                }
                EnvStage::Release => {
                    if self.release_samples == 0 {
                        self.stage = EnvStage::Done;
                        level = 0.0;
                        break;
                    }
                    let t = (self.stage_samples as f32 / self.release_samples as f32).min(1.0);
                    level = self.release_start * (1.0 - t);
                    self.stage_samples += 1;
                    if self.stage_samples >= self.release_samples {
                        self.stage = EnvStage::Done;
                        level = 0.0;
                    }
                    break;
                }
                EnvStage::Done => {
                    self.active = false;
                    return 0.0;
                }
            }
        }

        let sweep_t = (self.age as f32 / self.sweep_samples as f32).min(1.0);
        let freq = self.frequency + (self.frequency_end - self.frequency) * sweep_t;
        self.phase += freq / self.sample_rate;
        self.phase -= self.phase.floor(); // wrap into [0, 1)

        let wave = oscillate(self.waveform, self.phase, noise);

        wave * level * self.gain
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::priority;

    fn slot(active: bool, priority: u32, age: u32) -> VoiceSlot {
        VoiceSlot {
            active,
            priority,
            age,
        }
    }

    #[test]
    fn free_slot_is_preferred_over_stealing() {
        let slots = [slot(true, 9999, 0), slot(false, 0, 0), slot(false, 0, 0)];
        assert_eq!(select_voice(&slots, 0), VoiceChoice::Play(1));
    }

    #[test]
    fn steals_lowest_priority_when_full() {
        let slots = [slot(true, 2000, 1), slot(true, 500, 2), slot(true, 1500, 3)];
        // 500 is the least important, even though slot 0 is younger.
        assert_eq!(select_voice(&slots, 3000), VoiceChoice::Play(1));
    }

    #[test]
    fn never_steals_more_important_voice() {
        let slots = [slot(true, 2000, 0), slot(true, 2100, 0)];
        // Incoming is less important than every active voice: drop it.
        assert_eq!(select_voice(&slots, 1999), VoiceChoice::Drop);
    }

    #[test]
    fn equal_priority_may_steal() {
        let slots = [slot(true, 1000, 0)];
        assert_eq!(select_voice(&slots, 1000), VoiceChoice::Play(0));
    }

    #[test]
    fn ties_break_by_age_then_index() {
        // Same priority: the oldest voice wins.
        let slots = [
            slot(true, 1000, 5),
            slot(true, 1000, 9),
            slot(true, 1000, 1),
        ];
        assert_eq!(select_voice(&slots, 1000), VoiceChoice::Play(1));

        // Same priority and age: the lowest index wins.
        let slots = [slot(true, 1000, 7), slot(true, 1000, 7)];
        assert_eq!(select_voice(&slots, 1000), VoiceChoice::Play(0));
    }

    #[test]
    fn importance_dominates_distance() {
        // A nearby ambient voice still ranks below a distant world sound.
        let near_ambient = effective_priority(priority::AMBIENT, 0.0);
        let far_world = effective_priority(priority::WORLD, f32::MAX);
        assert!(near_ambient < far_world);

        // ...and below a distant critical sound.
        let far_critical = effective_priority(priority::CRITICAL, f32::MAX);
        assert!(far_world < far_critical);
    }

    #[test]
    fn proximity_breaks_ties_within_importance() {
        let near = effective_priority(priority::WORLD, 0.0);
        let mid = effective_priority(priority::WORLD, 100.0);
        let far = effective_priority(priority::WORLD, 10_000.0);
        assert!(near > mid);
        assert!(mid > far);
    }
}
