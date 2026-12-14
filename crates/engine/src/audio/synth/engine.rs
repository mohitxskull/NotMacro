//! Voice allocation, listener priorities and event dispatch for
//! [`SynthEngine`].

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use crate::audio::bus::{effective_gain, SharedBusGains, BUS_COUNT};
use crate::audio::presets::VoicePreset;
use crate::audio::sfx;
use crate::audio::spatial::ECHO_LEN;
use crate::audio::voice::{
    effective_priority, select_voice, Voice, VoiceChoice, VoiceSlot, MAX_VOICES,
};
use crate::audio::{AudioBus, AudioEvent};

use super::SynthEngine;

/// Listener position used for spatial priority and stereo panning.
#[derive(Clone, Copy)]
struct Listener {
    x: f32,
    y: f32,
}

impl SynthEngine {
    pub(crate) fn new(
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
    pub(crate) fn begin_block(&mut self, listener_x: f32, listener_y: f32) {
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
    pub(crate) fn drain_events(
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
    pub(crate) fn play_event(&mut self, event: AudioEvent, listener_x: f32, listener_y: f32) {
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
}
