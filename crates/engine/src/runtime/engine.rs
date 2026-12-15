//! Window and GL surface creation, plus the frame pacing controls.

use std::num::NonZeroU32;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};

use glow::HasContext;
use glutin::config::{Api, ConfigTemplateBuilder};
use glutin::context::{ContextApi, ContextAttributesBuilder, GlProfile, Version};
use glutin::display::{GetGlDisplay, GlDisplay};
use glutin::prelude::*;
use glutin::surface::{SurfaceAttributesBuilder, SwapInterval, WindowSurface};
use glutin_winit::DisplayBuilder;
use raw_window_handle::HasWindowHandle;
use winit::event_loop::EventLoop;
use winit::window::Window;

use super::{Engine, EngineConfig};
use crate::context::Context;
use crate::error::EngineError;

/// Frame rate used to pace the event loop when the config does not say.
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
    /// Creates the event loop, window, GL context and surface with defaults.
    ///
    /// Equivalent to [`Engine::with_config`] with [`EngineConfig::default`].
    pub fn new() -> Result<Self, EngineError> {
        Self::with_config(EngineConfig::default())
    }

    /// Creates the event loop, window, GL context and surface from `config`.
    ///
    /// The window is created with the configured title/size and vsync is
    /// applied when the platform supports swap control.
    pub fn with_config(config: EngineConfig) -> Result<Self, EngineError> {
        let config = config.sanitized();
        let event_loop = EventLoop::new()?;

        let window_builder = Window::default_attributes()
            .with_title(config.title.clone())
            .with_inner_size(config.logical_size());

        // glutin's config picker is infallible, so a missing configuration is
        // signalled by a flag + unwind and converted into an error below.
        let no_config = AtomicBool::new(false);
        let built = catch_unwind(AssertUnwindSafe(|| {
            DisplayBuilder::new()
                .with_window_attributes(Some(window_builder))
                .build(
                    &event_loop,
                    ConfigTemplateBuilder::new().with_api(Api::OPENGL),
                    |configs| match configs.reduce(|a, b| {
                        if b.num_samples() > a.num_samples() {
                            b
                        } else {
                            a
                        }
                    }) {
                        Some(config) => config,
                        None => {
                            no_config.store(true, Ordering::Relaxed);
                            panic!("no GL config is available");
                        }
                    },
                )
        }));
        let (window, gl_config) = match built {
            Ok(result) => result.map_err(|error| EngineError::platform(error.to_string()))?,
            Err(payload) => {
                if no_config.load(Ordering::Relaxed) {
                    return Err(EngineError::NoGlConfig);
                }
                resume_unwind(payload);
            }
        };

        let window = window.ok_or(EngineError::Window)?;
        let raw_window_handle = window.window_handle()?.as_raw();

        // The renderer is written against OpenGL 3.3 core (GLSL 330, VAOs,
        // instancing, texture arrays), so ask for that context explicitly
        // instead of accepting whatever the driver hands out.
        let context_attributes = ContextAttributesBuilder::new()
            .with_context_api(ContextApi::OpenGl(Some(Version::new(3, 3))))
            .with_profile(GlProfile::Core)
            .build(Some(raw_window_handle));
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

        // Vsync uses the swap interval when the platform supports it; pacing
        // below still applies when it does not.
        let swap_interval = if config.vsync {
            SwapInterval::Wait(NonZeroU32::MIN)
        } else {
            SwapInterval::DontWait
        };
        let _ = surface.set_swap_interval(&gl_context, swap_interval);

        let gl = unsafe {
            glow::Context::from_loader_function(|name| match std::ffi::CString::new(name) {
                Ok(name) => gl_config.display().get_proc_address(&name) as *const _,
                // GL names never contain interior NUL bytes; resolving to null
                // lets glow report the missing function instead of panicking.
                Err(_) => std::ptr::null(),
            })
        };

        let context = Context::new(window, gl);
        let frame_interval = config
            .frame_interval()
            .unwrap_or_else(|| std::time::Duration::from_secs_f64(1.0 / DEFAULT_FRAME_RATE));

        Ok(Self {
            surface,
            gl_context,
            context,
            event_loop: Some(event_loop),
            scroll: 0.0,
            clear_color: config.clear_color,
            frame_interval,
            uncapped: config.frame_rate.is_none(),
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
    ///
    /// Also clears the uncapped mode, so the new rate takes effect.
    pub fn set_frame_rate(&mut self, frames_per_second: f64) {
        if frames_per_second.is_finite() && frames_per_second > 0.0 {
            self.frame_interval = std::time::Duration::from_secs_f64(1.0 / frames_per_second);
            self.uncapped = false;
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
