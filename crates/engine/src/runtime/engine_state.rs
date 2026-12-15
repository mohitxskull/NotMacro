//! The [`Engine`] state: platform context, frame-loop controls and accessors.

use std::time::Duration;

use glutin::context::PossiblyCurrentContext;
use glutin::prelude::PossiblyCurrentGlContext;
use glutin::surface::{Surface, WindowSurface};
use winit::event_loop::EventLoop;
use winit::window::Window;

use crate::context::{Context, InputState};

/// The engine owns everything explicitly; there are no global/mutable statics.
///
/// Field order is deliberate: surface and GL context are declared before the
/// window they were created from, and the event loop after it, so Rust's
/// field-drop order releases the dependents before their dependencies.
pub struct Engine {
    // Platform state needed to drive winit's event loop and present frames.
    // Private: `context()`/`gl()`/`window()` are the public handles.
    pub(super) surface: Surface<WindowSurface>,
    pub(super) gl_context: PossiblyCurrentContext,
    pub(super) context: Context,
    pub(super) event_loop: Option<EventLoop<()>>,

    /// Mouse-wheel delta accumulated since the last frame, in "lines".
    ///
    /// The frame callback consumes this (e.g. for camera zoom) and resets it to
    /// zero through [`Engine::take_scroll`]. Kept here because `InputState` is
    /// intentionally button/key only.
    pub(super) scroll: f32,

    /// RGBA colour cleared before every frame.
    pub(super) clear_color: [f32; 4],
    /// Target time between frames while the loop is paced.
    pub(super) frame_interval: Duration,
    /// When true the loop runs as fast as possible (`ControlFlow::Poll`).
    pub(super) uncapped: bool,
    /// Set by [`Engine::request_exit`] and consumed by the event loop.
    pub(super) exit_requested: bool,
    /// Last known window scale factor, used to recompute the surface size when
    /// the DPI changes (the `ScaleFactorChanged` event arrives before the new
    /// inner size is applied to the window).
    pub(super) scale_factor: f64,
}

impl Drop for Engine {
    fn drop(&mut self) {
        // The window is dropped after this function returns (it is declared
        // after the surface/context), but the GL context must not still be
        // current when it is deleted.
        let _ = self.gl_context.make_not_current_in_place();
    }
}

impl Engine {
    /// The window context (window, GL loader and input snapshot).
    pub fn context(&self) -> &Context {
        &self.context
    }

    /// The current GL loader.
    pub fn gl(&self) -> &glow::Context {
        self.context.gl()
    }

    /// The window this engine draws to.
    pub fn window(&self) -> &Window {
        self.context.window()
    }

    /// The current input snapshot.
    pub fn input(&self) -> &InputState {
        self.context.input()
    }

    /// Mutable input state, for tools that inject input.
    pub fn input_mut(&mut self) -> &mut InputState {
        self.context.input_mut()
    }

    /// Mouse-wheel delta accumulated since the last call, reset to zero.
    pub fn take_scroll(&mut self) -> f32 {
        std::mem::take(&mut self.scroll)
    }

    /// Mouse-wheel delta accumulated since the last frame, without resetting.
    pub fn scroll(&self) -> f32 {
        self.scroll
    }

    /// The colour the runtime clears to before each frame.
    pub fn clear_color(&self) -> [f32; 4] {
        self.clear_color
    }

    /// Replaces the per-frame clear colour (clamped to `0..=1`).
    pub fn set_clear_color(&mut self, color: [f32; 4]) {
        self.clear_color = color.map(|channel| {
            if channel.is_finite() {
                channel.clamp(0.0, 1.0)
            } else {
                0.0
            }
        });
    }
}
