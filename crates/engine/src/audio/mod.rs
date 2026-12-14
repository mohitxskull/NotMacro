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
//! use notmacro_engine::audio::Audio;
//!
//! let mut audio = Audio::new();
//! engine.run(|engine| {
//!     let (cx, cy) = /* camera / listener center */;
//!     audio.set_listener(cx, cy);
//!     for event in game.drain_events() {
//!         // The game layer decides which sound kind each event maps to.
//!         let kind = event.sound_kind();
//!         let (x, y) = event.position();
//!         audio.play_sfx(kind, x, y);
//!     }
//!     audio.update();
//! })?;
//! ```

mod bus;
mod device;
mod presets;
mod spatial;
mod synth;
mod system;
mod voice;

pub use bus::AudioBus;
pub use system::Audio;
pub(crate) use system::AudioEvent;
pub mod priority;
pub mod sfx;
