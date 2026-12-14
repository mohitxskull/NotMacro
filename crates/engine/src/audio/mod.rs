//! Procedural, asset-free audio for NotMacro.
//!
//! This module owns a [`cpal`] output stream and a small real-time synthesizer.
//! All sound is generated mathematically (oscillators + envelopes + noise); no
//! files are decoded and no music is streamed.
//!
//! # Design
//!
//! The game thread never touches the audio device directly. Instead it calls
//! the cheap [`Audio::play_sfx`] method (or one of its named convenience
//! wrappers), which appends a *sound event* to a staging queue, and
//! [`Audio::update`] once per frame flushes that queue through an `mpsc`
//! channel to the cpal callback. The callback owns the synth voices, drains
//! the channel with `try_recv` (no allocation, no blocking) and produces
//! exactly the samples the device asks for. The listener position, per-bus
//! gains and the ambience toggle are shared through atomics so the callback can
//! apply stereo panning, distance attenuation and bus mixing without locking.
//! Spatial and bus gains are cached once per callback block, not per sample.
//!
//! # Why `std::sync::mpsc`
//!
//! The channel is a single-producer/single-consumer queue: the game thread owns
//! the only [`Sender`], the audio callback owns the only `Receiver`. The
//! callback side (`try_recv`) is allocation-free and never blocks, which is the
//! hard real-time requirement. `send` may allocate as the queue grows, but that
//! happens only on the game thread inside [`Audio::update`], never in the
//! callback. A hand-rolled lock-free ring would have to be *bounded*: it would
//! either drop events when full (a behaviour change) or grow, and growing while
//! the consumer reads is exactly the hard part `mpsc` already solves soundly
//! without a new crate. So `mpsc` is kept deliberately, not as a placeholder.
//!
//! The engine is deliberately game-agnostic: sounds are selected by an
//! arbitrary `u8` kind id (see [`sfx`] for the built-in defaults). A game layer
//! maps its own events to those ids however it likes.
//!
//! If no output device exists, or stream construction/starting fails,
//! [`Audio::new`] still returns a fully usable `Audio` that is silently a
//! no-op. This keeps headless builds and CI panic-free.
//!
//! # Example integration
//!
//! ```ignore
//! use notmacro_engine::audio::{Audio, sfx};
//!
//! let mut audio = Audio::new();
//! engine.run(|engine| {
//!     let (cx, cy) = /* camera / listener center */;
//!     audio.set_listener(cx, cy);
//!     for event in game.drain_events() {
//!         // The game layer decides which sound kind each event maps to.
//!         let kind = match event {
//!             GameEvent::Shoot { kind, .. } => kind,
//!             GameEvent::Explosion { .. }   => sfx::BURST,
//!             GameEvent::Select { .. }      => sfx::BLIP,
//!             GameEvent::UnitDied { .. }    => sfx::FALLING,
//!         };
//!         let (x, y) = event.position();
//!         audio.play_sfx(kind, x, y);
//!     }
//!     audio.update();
//! })?;
//! ```

mod bus;
mod device;
mod effects;
mod presets;
mod synth;
mod voice;

pub use bus::AudioBus;
pub use presets::{priority, sfx};

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;

use cpal::Stream;

use bus::SharedBusGains;
use device::try_build_stream;

/// An event sent from the game thread to the audio callback.
///
/// Positions are world-space `f32` coordinates; panning and attenuation are
/// computed against the current listener position when the voice is rendered.
/// `kind` is an arbitrary sound id chosen by the caller and `priority` is its
/// importance on the [`priority`] scale.
#[derive(Clone, Copy, Debug)]
struct AudioEvent {
    x: f32,
    y: f32,
    kind: u8,
    priority: u8,
    /// Mix destination (world SFX, UI, ambience, ...).
    bus: AudioBus,
}

/// Public handle to the procedural audio system.
///
/// Create once with [`Audio::new`], then from the frame loop call
/// [`Audio::set_listener`], dispatch game events through the `play_*` methods,
/// and finally call [`Audio::update`] to flush queued events to the audio
/// thread. Every method is safe to call when no audio device is available; in
/// that case the calls are no-ops.
pub struct Audio {
    /// Game-thread-only staging queue. Not shared with the callback, so it
    /// needs no lock: the queue methods take `&mut self`.
    pending: VecDeque<AudioEvent>,
    /// `None` when there is no device/callback to receive our events.
    tx: Option<Sender<AudioEvent>>,
    /// Listener position shared with the callback via atomics (f32 bits).
    listener_x: Arc<AtomicU32>,
    listener_y: Arc<AtomicU32>,
    /// Per-bus gains shared with the callback.
    bus_gains: Arc<SharedBusGains>,
    /// Procedural ambience on/off flag shared with the callback (`0`/`1`).
    ambience: Arc<AtomicU32>,
    /// Kept alive for as long as `Audio` exists; underscore avoids dead-code lint.
    _stream: Option<Stream>,
}

impl Audio {
    /// Create the audio system and try to open an output stream.
    ///
    /// Never panics. If no device is present or the stream cannot be built or
    /// started, the returned `Audio` is a silent no-op.
    pub fn new() -> Self {
        // Unbounded SPSC channel: the callback's `try_recv` is allocation-free,
        // and the game thread's `send` is the only place that may allocate.
        // See the module docs for why this is preferred over a bounded ring.
        let (tx, rx) = mpsc::channel::<AudioEvent>();
        let listener_x = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let listener_y = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let bus_gains = Arc::new(SharedBusGains::new());
        let ambience = Arc::new(AtomicU32::new(0));

        let stream = try_build_stream(
            rx,
            Arc::clone(&listener_x),
            Arc::clone(&listener_y),
            Arc::clone(&bus_gains),
            Arc::clone(&ambience),
        );
        // Drop the sender if nobody is listening, so a headless build never
        // accumulates unbounded events in the channel.
        let tx = if stream.is_some() { Some(tx) } else { None };

        Self {
            pending: VecDeque::new(),
            tx,
            listener_x,
            listener_y,
            bus_gains,
            ambience,
            _stream: stream,
        }
    }

    /// Update the listener position (e.g. camera center) in world space.
    ///
    /// Used by the callback for stereo panning and distance attenuation of
    /// subsequently rendered frames. Lock-free and safe to call every frame.
    pub fn set_listener(&self, x: f32, y: f32) {
        self.listener_x.store(x.to_bits(), Ordering::Relaxed);
        self.listener_y.store(y.to_bits(), Ordering::Relaxed);
    }

    /// Set the gain of one [`AudioBus`].
    ///
    /// Gain is clamped to `0.0..=4.0`; `NaN` is treated as unity. The
    /// [`AudioBus::Master`] gain scales every other bus. Changes are picked up
    /// by the audio callback at the start of its next block.
    pub fn set_bus_gain(&self, bus: AudioBus, gain: f32) {
        self.bus_gains.set(bus, gain);
    }

    /// Current gain of one [`AudioBus`].
    pub fn bus_gain(&self, bus: AudioBus) -> f32 {
        self.bus_gains.get(bus)
    }

    /// Enable or disable the procedural ambience bed (low drone + noise).
    ///
    /// The bed fades in/out smoothly and is routed through
    /// [`AudioBus::Ambient`], so it also respects that bus and the master gain.
    pub fn set_ambience(&self, enabled: bool) {
        self.ambience
            .store(if enabled { 1 } else { 0 }, Ordering::Relaxed);
    }

    /// `true` if the procedural ambience bed is enabled.
    pub fn ambience_enabled(&self) -> bool {
        self.ambience.load(Ordering::Relaxed) != 0
    }

    /// Queue a one-shot sound of arbitrary `kind` at world position `(x, y)`.
    ///
    /// This is the engine-generic core API: the caller decides what each `u8`
    /// means. The built-in defaults are listed in [`sfx`]; unrecognised ids
    /// fall back to [`sfx::BLIP`] so no id is ever silent. The sound gets
    /// [`priority::DEFAULT`] importance; use [`Audio::play_sfx_with_priority`]
    /// to say how important it is when the voice pool is full. Call
    /// [`Audio::update`] afterwards to flush the queued sound to the audio
    /// thread.
    pub fn play_sfx(&mut self, kind: u8, x: f32, y: f32) {
        self.play_sfx_on(AudioBus::Sfx, kind, x, y);
    }

    /// Queue a one-shot sound routed to a specific [`AudioBus`].
    ///
    /// Same as [`Audio::play_sfx`] but lets the caller choose the mix
    /// destination (UI, ambience, ...). Uses [`priority::DEFAULT`] importance.
    pub fn play_sfx_on(&mut self, bus: AudioBus, kind: u8, x: f32, y: f32) {
        self.queue_sfx(bus, kind, x, y, priority::DEFAULT);
    }

    /// Queue a one-shot sound with an explicit [`priority`] level.
    ///
    /// The priority only matters when all voices are busy: a new sound may
    /// steal the lowest-priority voice, but never one that is more important
    /// than itself. Values above [`priority::MAX`] are clamped. This is a
    /// strict superset of [`Audio::play_sfx`], which uses
    /// [`priority::DEFAULT`].
    pub fn play_sfx_with_priority(&mut self, kind: u8, x: f32, y: f32, priority: u8) {
        self.queue_sfx(AudioBus::Sfx, kind, x, y, priority);
    }

    /// Queue an event on `bus` with clamped priority.
    fn queue_sfx(&mut self, bus: AudioBus, kind: u8, x: f32, y: f32, priority: u8) {
        self.queue(AudioEvent {
            x,
            y,
            kind,
            priority: priority.min(priority::MAX),
            bus,
        });
    }

    /// Convenience wrapper for [`sfx::ZAP`]: a short, bright descending sound.
    pub fn play_zap(&mut self, x: f32, y: f32) {
        self.play_sfx(sfx::ZAP, x, y);
    }

    /// Convenience wrapper for [`sfx::IMPACT`]: a weighty low impact.
    pub fn play_impact(&mut self, x: f32, y: f32) {
        self.play_sfx(sfx::IMPACT, x, y);
    }

    /// Convenience wrapper for [`sfx::BURST`]: a noisy burst with a low thump.
    pub fn play_burst(&mut self, x: f32, y: f32) {
        self.play_sfx(sfx::BURST, x, y);
    }

    /// Convenience wrapper for [`sfx::BLIP`]: a short rising acknowledgement.
    ///
    /// Routed to [`AudioBus::Ui`] and queued at [`priority::CRITICAL`] because
    /// blips are UI feedback and should never be stolen by distant world
    /// sounds.
    pub fn play_blip(&mut self, x: f32, y: f32) {
        self.queue_sfx(AudioBus::Ui, sfx::BLIP, x, y, priority::CRITICAL);
    }

    /// Convenience wrapper for [`sfx::FALLING`]: a descending, fading tone.
    pub fn play_falling(&mut self, x: f32, y: f32) {
        self.play_sfx(sfx::FALLING, x, y);
    }

    /// Flush all queued events to the audio thread.
    ///
    /// Call this once per frame, after dispatching the frame's game events and
    /// after updating the listener. The audio callback drains the channel and
    /// advances synth voices in real time as it renders each device buffer.
    /// When audio is disabled this simply discards queued events.
    pub fn update(&mut self) {
        if let Some(tx) = &self.tx {
            while let Some(event) = self.pending.pop_front() {
                if tx.send(event).is_err() {
                    // Callback is gone; drop the rest to avoid unbounded growth.
                    break;
                }
            }
        }
        self.pending.clear();
    }

    /// Append an event to the staging queue.
    fn queue(&mut self, event: AudioEvent) {
        self.pending.push_back(event);
    }

    /// `true` if a real output stream was opened and started.
    pub fn is_available(&self) -> bool {
        self.tx.is_some()
    }
}

impl Default for Audio {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::Receiver;

    /// An `Audio` with no device, optionally wired to a test receiver.
    fn test_audio(tx: Option<Sender<AudioEvent>>) -> Audio {
        Audio {
            pending: VecDeque::new(),
            tx,
            listener_x: Arc::new(AtomicU32::new(0.0f32.to_bits())),
            listener_y: Arc::new(AtomicU32::new(0.0f32.to_bits())),
            bus_gains: Arc::new(SharedBusGains::new()),
            ambience: Arc::new(AtomicU32::new(0)),
            _stream: None,
        }
    }

    fn drain(rx: &Receiver<AudioEvent>) -> Vec<AudioEvent> {
        rx.try_iter().collect()
    }

    #[test]
    fn queued_events_are_flushed_in_order_and_cleared() {
        let (tx, rx) = mpsc::channel();
        let mut audio = test_audio(Some(tx));

        audio.play_sfx(sfx::ZAP, 1.0, 2.0);
        audio.play_blip(3.0, 4.0);
        audio.play_sfx_on(AudioBus::Ambient, sfx::BURST, 5.0, 6.0);
        assert_eq!(audio.pending.len(), 3);

        audio.update();
        assert!(audio.pending.is_empty());

        let events = drain(&rx);
        assert_eq!(events.len(), 3);
        assert_eq!((events[0].kind, events[0].bus), (sfx::ZAP, AudioBus::Sfx));
        assert_eq!((events[1].kind, events[1].bus), (sfx::BLIP, AudioBus::Ui));
        assert_eq!(
            (events[2].kind, events[2].bus),
            (sfx::BURST, AudioBus::Ambient)
        );
        assert_eq!((events[2].x, events[2].y), (5.0, 6.0));

        // A second update with nothing queued forwards nothing.
        audio.update();
        assert!(drain(&rx).is_empty());
    }

    #[test]
    fn priority_is_clamped_when_queued() {
        let mut audio = test_audio(None);
        audio.play_sfx_with_priority(sfx::IMPACT, 0.0, 0.0, u8::MAX);
        assert_eq!(
            audio.pending.back().expect("event queued").priority,
            priority::MAX
        );
    }

    #[test]
    fn update_discards_events_without_a_receiver() {
        // No device: `tx` is `None`, so events are dropped instead of piling up.
        let mut audio = test_audio(None);
        audio.play_sfx(sfx::FALLING, 0.0, 0.0);
        audio.update();
        assert!(audio.pending.is_empty());

        // Receiver already gone: `send` fails, the rest is dropped, no panic.
        let (tx, rx) = mpsc::channel();
        let mut audio = test_audio(Some(tx));
        drop(rx);
        audio.play_sfx(sfx::FALLING, 0.0, 0.0);
        audio.play_sfx(sfx::ZAP, 0.0, 0.0);
        audio.update();
        assert!(audio.pending.is_empty());
    }
}
