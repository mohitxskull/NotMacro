//! Audio bus routing and per-bus gain.
//!
//! Every sound is routed to one [`AudioBus`]. The [`AudioBus::Master`] bus
//! scales the final mix, while the other buses group sounds by purpose (world
//! effects, UI feedback, ambience). Gains live in atomics so the game thread can
//! change them at any time while the audio callback only ever performs
//! lock-free loads.

use std::sync::atomic::{AtomicU32, Ordering};

/// Number of buses, including [`AudioBus::Master`].
pub(super) const BUS_COUNT: usize = 4;

/// Upper bound for any bus gain, to keep a stray value from blowing up the mix.
pub(super) const MAX_BUS_GAIN: f32 = 4.0;

/// Destination of a sound in the mix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum AudioBus {
    /// Final output bus; scales everything else.
    Master = 0,
    /// World sound effects (the default for [`super::Audio::play_sfx`]).
    Sfx = 1,
    /// UI feedback such as blips.
    Ui = 2,
    /// Background ambience and ambient one-shots.
    Ambient = 3,
}

impl AudioBus {
    /// Every bus, useful for iterating UI controls.
    pub const ALL: [AudioBus; BUS_COUNT] = [
        AudioBus::Master,
        AudioBus::Sfx,
        AudioBus::Ui,
        AudioBus::Ambient,
    ];

    /// Stable array index for this bus.
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// Clamp a requested gain into a safe range.
///
/// Negative gains are muted, huge gains are capped at [`MAX_BUS_GAIN`], and a
/// `NaN` (which would poison the whole mix) falls back to unity.
pub(super) fn sanitize_gain(gain: f32) -> f32 {
    if gain.is_nan() {
        1.0
    } else {
        gain.clamp(0.0, MAX_BUS_GAIN)
    }
}

/// Effective gain for a sound routed to `bus`.
///
/// The master bus scales every other bus (and itself); this is the value the
/// mixer folds into each voice once per callback block.
pub(super) fn effective_gain(gains: &[f32; BUS_COUNT], bus: AudioBus) -> f32 {
    let own = sanitize_gain(gains[bus.index()]);
    if bus == AudioBus::Master {
        own
    } else {
        own * sanitize_gain(gains[AudioBus::Master.index()])
    }
}

/// Bus gains shared between the game thread and the audio callback.
///
/// Each gain is stored as the bits of an `f32` in a relaxed atomic: reads and
/// writes never block and never allocate.
pub(super) struct SharedBusGains {
    gains: [AtomicU32; BUS_COUNT],
}

impl SharedBusGains {
    pub(super) fn new() -> Self {
        Self {
            gains: core::array::from_fn(|_| AtomicU32::new(1.0f32.to_bits())),
        }
    }

    /// Set one bus gain, sanitising it first.
    pub(super) fn set(&self, bus: AudioBus, gain: f32) {
        self.gains[bus.index()].store(sanitize_gain(gain).to_bits(), Ordering::Relaxed);
    }

    /// Read one bus gain.
    pub(super) fn get(&self, bus: AudioBus) -> f32 {
        f32::from_bits(self.gains[bus.index()].load(Ordering::Relaxed))
    }

    /// Read every bus gain once, for use across a whole callback block.
    pub(super) fn snapshot(&self) -> [f32; BUS_COUNT] {
        core::array::from_fn(|index| f32::from_bits(self.gains[index].load(Ordering::Relaxed)))
    }
}

impl Default for SharedBusGains {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gains_are_clamped_and_nan_is_unity() {
        assert_eq!(sanitize_gain(-1.0), 0.0);
        assert_eq!(sanitize_gain(0.5), 0.5);
        assert_eq!(sanitize_gain(99.0), MAX_BUS_GAIN);
        assert_eq!(sanitize_gain(f32::NAN), 1.0);
        assert_eq!(sanitize_gain(f32::INFINITY), MAX_BUS_GAIN);
    }

    #[test]
    fn master_scales_every_other_bus() {
        let mut gains = [1.0; BUS_COUNT];
        gains[AudioBus::Master.index()] = 0.5;
        gains[AudioBus::Sfx.index()] = 0.8;
        gains[AudioBus::Ui.index()] = 0.25;

        assert_eq!(effective_gain(&gains, AudioBus::Master), 0.5);
        assert_eq!(effective_gain(&gains, AudioBus::Sfx), 0.4);
        assert_eq!(effective_gain(&gains, AudioBus::Ui), 0.125);
        assert_eq!(effective_gain(&gains, AudioBus::Ambient), 0.5);
    }

    #[test]
    fn shared_gains_round_trip_and_clamp() {
        let shared = SharedBusGains::new();
        assert_eq!(shared.get(AudioBus::Sfx), 1.0);

        shared.set(AudioBus::Sfx, 2.5);
        assert_eq!(shared.get(AudioBus::Sfx), 2.5);

        shared.set(AudioBus::Sfx, -3.0);
        assert_eq!(shared.get(AudioBus::Sfx), 0.0);

        shared.set(AudioBus::Sfx, 99.0);
        assert_eq!(shared.get(AudioBus::Sfx), MAX_BUS_GAIN);

        let snapshot = shared.snapshot();
        assert_eq!(snapshot[AudioBus::Sfx.index()], MAX_BUS_GAIN);
        assert_eq!(snapshot[AudioBus::Master.index()], 1.0);
    }
}
