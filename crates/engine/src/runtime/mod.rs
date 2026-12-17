//! The winit event loop, [`Engine`] and its per-frame driver.
//!
//! # Layout
//!
//! - `engine_state`: the [`Engine`] struct, accessors and platform teardown.
//! - `engine`: window/GL-surface creation from [`EngineConfig`] and pacing.
//! - `config`: [`EngineConfig`], the window/presentation/frame-rate settings.
//! - `handler`: [`EngineHandler`], [`FrameContext`] and [`EngineEvent`].
//! - `app`: the [`ApplicationHandler`](winit::application::ApplicationHandler)
//!   that drives redraws, events and frame callbacks.

mod app;
mod buttons;
mod config;
mod engine;
mod engine_state;
mod handler;

pub use config::EngineConfig;
pub use engine_state::Engine;
pub use handler::{EngineEvent, EngineHandler, FrameContext, Modifiers, MouseButton};
