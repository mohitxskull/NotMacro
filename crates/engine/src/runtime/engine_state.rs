//! The [`Engine`] state: window context plus frame-loop controls.

use std::time::Duration;

use glutin::context::PossiblyCurrentContext;
use glutin::surface::{Surface, WindowSurface};
use winit::event_loop::EventLoop;

use crate::context::Context;

/// The engine owns everything explicitly; there are no global/mutable statics.
pub struct Engine {
    pub context: Context,

    /// Mouse-wheel delta accumulated since the last frame, in "lines".
    ///
    /// The frame callback consumes this (e.g. for camera zoom) and resets it to
    /// zero. Kept here because `InputState` is intentionally button/key only.
    pub scroll: f32,

    // Platform state needed to drive winit's event loop and present frames.
    // Kept private so that `context` remains the single public handle for agents.
    pub(super) event_loop: Option<EventLoop<()>>,
    pub(super) gl_context: PossiblyCurrentContext,
    pub(super) surface: Surface<WindowSurface>,

    /// Target time between frames while the loop is paced.
    pub(super) frame_interval: Duration,
    /// When true the loop runs as fast as possible (`ControlFlow::Poll`).
    /// Intended for benchmarks; the default is paced and does not peg the CPU.
    pub(super) uncapped: bool,
    /// Set by [`Engine::request_exit`] and consumed by the event loop.
    pub(super) exit_requested: bool,
    /// Last known window scale factor, used to recompute the surface size when
    /// the DPI changes (the `ScaleFactorChanged` event arrives before the new
    /// inner size is applied to the window).
    pub(super) scale_factor: f64,
}
