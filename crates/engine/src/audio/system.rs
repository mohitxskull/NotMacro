//! The procedural audio system: device wiring and the game-thread handle.

use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::Arc;

use cpal::Stream;

use super::bus::SharedBusGains;
use super::device::try_build_stream;
use super::{priority, sfx, AudioBus};

/// Maximum number of staged events kept between flushes.
///
/// The audio callback drains the channel in real time, so this only bounds the
/// game-thread staging queue: a frame that never calls [`Audio::update`] (or a
/// caller that queues faster than it flushes) cannot grow it without limit.
pub(super) const MAX_PENDING: usize = 1024;

/// Capacity of the bounded channel to the audio callback.
///
/// One buffer of typical synth events; the callback drains it every device
/// buffer. When a stalled callback keeps its receiver alive, the game thread
/// drops events instead of growing the queue without bound.
pub(super) const CHANNEL_CAPACITY: usize = 256;

/// An event sent from the game thread to the audio callback.
///
/// Positions are world-space `f32` coordinates; panning and attenuation are
/// computed against the current listener position when the voice is rendered.
/// `kind` is an arbitrary sound id chosen by the caller and `priority` is its
/// importance on the [`priority`] scale.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AudioEvent {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) kind: u8,
    pub(super) priority: u8,
    /// Mix destination (world SFX, UI, ambience, ...).
    pub(super) bus: AudioBus,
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
    pub(super) pending: VecDeque<AudioEvent>,
    /// `None` when there is no device/callback to receive our events.
    pub(super) tx: Option<SyncSender<AudioEvent>>,
    /// Listener position shared with the callback via atomics (f32 bits).
    pub(super) listener_x: Arc<AtomicU32>,
    pub(super) listener_y: Arc<AtomicU32>,
    /// Per-bus gains shared with the callback.
    pub(super) bus_gains: Arc<SharedBusGains>,
    /// Procedural ambience on/off flag shared with the callback (`0`/`1`).
    pub(super) ambience: Arc<AtomicU32>,
    /// The cpal output stream, held purely for RAII.
    ///
    /// The stream owns the audio callback: dropping it stops audio, so it must
    /// live exactly as long as `Audio` (it is only taken when the callback is
    /// known to be gone).
    pub(super) stream: Option<Stream>,
}

impl Audio {
    /// Create the audio system and try to open an output stream.
    ///
    /// Never panics. cpal probing and stream construction are wrapped in
    /// `catch_unwind`, so a panic in a platform backend also falls back to the
    /// silent no-op. If no device is present or the stream cannot be built or
    /// started, the returned `Audio` is a silent no-op.
    pub fn new() -> Self {
        // Bounded SPSC channel: the callback's `try_recv` is allocation-free
        // and never blocks, and a stalled callback cannot grow the queue
        // without bound (the game thread drops events when it is full).
        let (tx, rx) = mpsc::sync_channel::<AudioEvent>(CHANNEL_CAPACITY);
        let listener_x = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let listener_y = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let bus_gains = Arc::new(SharedBusGains::new());
        let ambience = Arc::new(AtomicU32::new(0));

        let stream = catch_unwind(AssertUnwindSafe(|| {
            try_build_stream(
                rx,
                Arc::clone(&listener_x),
                Arc::clone(&listener_y),
                Arc::clone(&bus_gains),
                Arc::clone(&ambience),
            )
        }))
        .ok()
        .flatten();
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
            stream,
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
        let mut disconnected = false;
        if let Some(tx) = &self.tx {
            while let Some(event) = self.pending.pop_front() {
                match tx.try_send(event) {
                    Ok(()) => {}
                    Err(TrySendError::Full(_)) => {
                        // The callback is not draining fast enough: drop the
                        // rest of this frame instead of growing the queue.
                        break;
                    }
                    Err(TrySendError::Disconnected(_)) => {
                        // Callback is gone; tear the stream down below.
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        self.pending.clear();
        if disconnected {
            // Tear the stream down too: keeping it would keep a dead callback
            // (and its queue) alive and accept events forever.
            self.tx = None;
            let _ = self.stream.take();
        }
    }

    /// Append an event to the staging queue, dropping the oldest when full.
    fn queue(&mut self, event: AudioEvent) {
        if self.pending.len() >= MAX_PENDING {
            self.pending.pop_front();
        }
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
