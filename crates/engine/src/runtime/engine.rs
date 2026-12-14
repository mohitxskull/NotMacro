//! Window and GL surface creation, plus the frame pacing controls.

use std::num::NonZeroU32;
use std::time::Duration;

use glow::HasContext;
use glutin::config::ConfigTemplateBuilder;
use glutin::context::ContextAttributesBuilder;
use glutin::display::{GetGlDisplay, GlDisplay};
use glutin::prelude::*;
use glutin::surface::{SurfaceAttributesBuilder, SwapInterval, WindowSurface};
use glutin_winit::DisplayBuilder;
use raw_window_handle::HasWindowHandle;
use winit::event_loop::EventLoop;
use winit::window::Window;

use super::Engine;
use crate::context::Context;
use crate::error::EngineError;

/// Frame rate used to pace the event loop when it is not uncapped.
const DEFAULT_FRAME_RATE: f64 = 60.0;

/// Returns `value` as a non-zero integer, clamping zero to one.
fn nonzero_or_one(value: u32) -> NonZeroU32 {
    match NonZeroU32::new(value) {
        Some(value) => value,
        None => NonZeroU32::MIN,
    }
}

/// Converts a dimension to the GL viewport's `i32`, saturating at the maximum.
fn to_i32(value: u32) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

impl Engine {
    /// Creates the event loop, window, GL context and surface.
    ///
    /// The window is sized 1280x720 and vsync is requested when the platform
    /// supports swap control.
    pub fn new() -> Result<Self, EngineError> {
        let event_loop = EventLoop::new()?;

        let window_builder = Window::default_attributes()
            .with_title("NotMacro")
            .with_inner_size(winit::dpi::LogicalSize::new(1280u32, 720u32));

        let (window, gl_config) = DisplayBuilder::new()
            .with_window_attributes(Some(window_builder))
            .build(&event_loop, ConfigTemplateBuilder::new(), |configs| {
                match configs.reduce(|a, b| {
                    if b.num_samples() > a.num_samples() {
                        b
                    } else {
                        a
                    }
                }) {
                    Some(config) => config,
                    // The picker callback cannot return an error, and a display
                    // with no config cannot create a context anyway.
                    None => panic!("no GL config is available"),
                }
            })?;

        let window = window.ok_or(EngineError::Window)?;
        let raw_window_handle = window.window_handle()?.as_raw();

        let context_attributes = ContextAttributesBuilder::new().build(Some(raw_window_handle));
        let gl_context = unsafe {
            gl_config
                .display()
                .create_context(&gl_config, &context_attributes)?
        };

        let inner_size = window.inner_size();
        let scale_factor = window.scale_factor();
        let surface_attributes = SurfaceAttributesBuilder::<WindowSurface>::new().build(
            raw_window_handle,
            nonzero_or_one(inner_size.width),
            nonzero_or_one(inner_size.height),
        );
        let surface = unsafe {
            gl_config
                .display()
                .create_window_surface(&gl_config, &surface_attributes)?
        };
        let gl_context = gl_context.make_current(&surface)?;

        // Vsync on by default: the swap blocks until the next vblank, which
        // paces the loop without busy-waiting. Platforms without swap-control
        // extensions report an error here; pacing below still applies.
        let _ = surface.set_swap_interval(&gl_context, SwapInterval::Wait(NonZeroU32::MIN));

        let gl = unsafe {
            glow::Context::from_loader_function(|name| match std::ffi::CString::new(name) {
                Ok(name) => gl_config.display().get_proc_address(&name) as *const _,
                // GL names never contain interior NUL bytes; resolving to null
                // lets glow report the missing function instead of panicking.
                Err(_) => std::ptr::null(),
            })
        };

        let context = Context::new(window, gl);

        Ok(Self {
            context,
            scroll: 0.0,
            event_loop: Some(event_loop),
            gl_context,
            surface,
            frame_interval: Duration::from_secs_f64(1.0 / DEFAULT_FRAME_RATE),
            uncapped: false,
            exit_requested: false,
            scale_factor,
        })
    }

    /// Ask the event loop to stop after the current frame.
    ///
    /// App code calls this (for example from a Quit button) instead of
    /// `std::process::exit`, so pending teardown still runs.
    pub fn request_exit(&mut self) {
        self.exit_requested = true;
    }

    /// Whether [`Engine::request_exit`] has been called.
    pub fn exit_requested(&self) -> bool {
        self.exit_requested
    }

    /// Set the target frame rate used while the loop is paced.
    pub fn set_frame_rate(&mut self, frames_per_second: f64) {
        if frames_per_second.is_finite() && frames_per_second > 0.0 {
            self.frame_interval = Duration::from_secs_f64(1.0 / frames_per_second);
        }
    }

    /// Run the event loop as fast as possible instead of pacing it.
    ///
    /// Intended for benchmarks. Vsync (if enabled) still throttles the swap.
    pub fn set_uncapped(&mut self, uncapped: bool) {
        self.uncapped = uncapped;
    }

    /// Enable or disable vsync on the window surface.
    pub fn set_vsync(&self, enabled: bool) {
        let interval = if enabled {
            SwapInterval::Wait(NonZeroU32::MIN)
        } else {
            SwapInterval::DontWait
        };
        let _ = self.surface.set_swap_interval(&self.gl_context, interval);
    }

    /// Resize the GL surface and viewport to match the window's drawable area.
    pub(super) fn resize_surface(&self, width: u32, height: u32) {
        let w = nonzero_or_one(width);
        let h = nonzero_or_one(height);
        self.surface.resize(&self.gl_context, w, h);
        unsafe {
            self.context
                .gl()
                .viewport(0, 0, to_i32(width), to_i32(height));
        }
    }
}
