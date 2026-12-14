//! The winit event loop, [`Engine`] and its per-frame driver.
//!
//! # Layout
//!
//! - `engine_state`: the [`Engine`] struct itself (context and frame-loop state).
//! - `engine`: window/GL-surface creation and frame pacing controls.
//! - `app`: the [`ApplicationHandler`](winit::application::ApplicationHandler)
//!   that drives redraws and frame callbacks.

mod app;
mod engine;
mod engine_state;

pub use engine_state::Engine;
