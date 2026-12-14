pub mod anim;
pub mod audio;
pub mod context;
pub mod ecs;
pub mod jobs;
pub mod particles;
pub mod persistence;
pub mod procedural;
pub mod profiler;
pub mod renderer;
pub mod resources;
pub mod rng;
pub mod sim;

// Facade re-exports: games depend on the engine crate, not on the
// implementation crates it happens to use internally.
pub use glam;
pub use glow;
pub use rand;
pub use rand_chacha;
pub use winit::keyboard::KeyCode;

use std::error::Error;
use std::num::NonZeroU32;
use std::time::{Duration, Instant};

use glow::HasContext;
use glutin::config::ConfigTemplateBuilder;
use glutin::context::{ContextAttributesBuilder, PossiblyCurrentContext};
use glutin::display::{GetGlDisplay, GlDisplay};
use glutin::prelude::*;
use glutin::surface::{Surface, SurfaceAttributesBuilder, SwapInterval, WindowSurface};
use glutin_winit::DisplayBuilder;
use raw_window_handle::HasWindowHandle;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::PhysicalKey;
use winit::window::Window;

use crate::context::Context;

/// Frame rate used to pace the event loop when it is not uncapped.
const DEFAULT_FRAME_RATE: f64 = 60.0;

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
    event_loop: Option<EventLoop<()>>,
    gl_context: PossiblyCurrentContext,
    surface: Surface<WindowSurface>,

    /// Target time between frames while the loop is paced.
    frame_interval: Duration,
    /// When true the loop runs as fast as possible (`ControlFlow::Poll`).
    /// Intended for benchmarks; the default is paced and does not peg the CPU.
    uncapped: bool,
    /// Set by [`Engine::request_exit`] and consumed by the event loop.
    exit_requested: bool,
    /// Last known window scale factor, used to recompute the surface size when
    /// the DPI changes (the `ScaleFactorChanged` event arrives before the new
    /// inner size is applied to the window).
    scale_factor: f64,
}

impl Engine {
    pub fn new() -> Result<Self, Box<dyn Error>> {
        let event_loop = EventLoop::new()?;

        let window_builder = Window::default_attributes()
            .with_title("NotMacro")
            .with_inner_size(winit::dpi::LogicalSize::new(1280u32, 720u32));

        let (window, gl_config) = DisplayBuilder::new()
            .with_window_attributes(Some(window_builder))
            .build(&event_loop, ConfigTemplateBuilder::new(), |configs| {
                configs
                    .reduce(|a, b| {
                        if b.num_samples() > a.num_samples() {
                            b
                        } else {
                            a
                        }
                    })
                    .expect("at least one GL config must be available")
            })?;

        let window = window.ok_or("failed to create a window")?;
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
            NonZeroU32::new(inner_size.width).unwrap_or(NonZeroU32::new(1).unwrap()),
            NonZeroU32::new(inner_size.height).unwrap_or(NonZeroU32::new(1).unwrap()),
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
        let _ = surface.set_swap_interval(
            &gl_context,
            SwapInterval::Wait(NonZeroU32::new(1).expect("1 is non-zero")),
        );

        let gl = unsafe {
            glow::Context::from_loader_function(|name| {
                let name = std::ffi::CString::new(name)
                    .expect("GL function names must not contain interior NUL bytes");
                gl_config.display().get_proc_address(&name) as *const _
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
            SwapInterval::Wait(NonZeroU32::new(1).expect("1 is non-zero"))
        } else {
            SwapInterval::DontWait
        };
        let _ = self.surface.set_swap_interval(&self.gl_context, interval);
    }

    /// Resize the GL surface and viewport to match the window's drawable area.
    fn resize_surface(&self, width: u32, height: u32) {
        let w = NonZeroU32::new(width).unwrap_or(NonZeroU32::new(1).unwrap());
        let h = NonZeroU32::new(height).unwrap_or(NonZeroU32::new(1).unwrap());
        self.surface.resize(&self.gl_context, w, h);
        unsafe {
            self.context.gl.viewport(
                0,
                0,
                i32::try_from(width).unwrap_or(i32::MAX),
                i32::try_from(height).unwrap_or(i32::MAX),
            );
        }
    }

    /// Owns the winit event loop and invokes `f(&mut engine)` once per frame
    /// (after clearing, before swapping buffers).
    pub fn run<F: FnMut(&mut Engine)>(self, mut f: F) -> Result<(), Box<dyn Error>> {
        self.run_with(|_engine| (), move |engine, _state| f(engine))
    }

    /// Like [`Engine::run`], but runs `setup` exactly once on the first frame
    /// and passes the value it returns to every `frame` call.
    ///
    /// The setup closure runs inside `RedrawRequested`, after the GL context has
    /// been made current, so it is the correct place to create GPU resources
    /// (renderer, procedural atlas, ...). `frame` is called every frame with the
    /// same state value.
    pub fn run_with<S, G, F>(self, setup: G, frame: F) -> Result<(), Box<dyn Error>>
    where
        G: FnOnce(&mut Engine) -> S,
        F: FnMut(&mut Engine, &mut S),
    {
        self.run_with_teardown(setup, frame, |_engine, _state| ())
    }

    /// Like [`Engine::run_with`], but also runs `teardown` after the event loop
    /// stops, while the GL context can still be made current.
    ///
    /// This is where GPU resources owned by the setup state should be released
    /// (renderer, post-process, [`crate::resources::Resources`]). Because the
    /// teardown closure receives the state by value, the audio stream and any
    /// other CPU-side resources are dropped normally afterwards.
    pub fn run_with_teardown<S, G, F, T>(
        mut self,
        setup: G,
        frame: F,
        teardown: T,
    ) -> Result<(), Box<dyn Error>>
    where
        G: FnOnce(&mut Engine) -> S,
        F: FnMut(&mut Engine, &mut S),
        T: FnOnce(&mut Engine, S),
    {
        let event_loop = self
            .event_loop
            .take()
            .ok_or("the event loop has already been consumed")?;
        let mut app = App {
            engine: self,
            setup: Some(setup),
            state: None,
            frame,
            teardown: Some(teardown),
            next_frame: Instant::now(),
        };
        let result = event_loop.run_app(&mut app);

        // The context may no longer be current after the last event, but the
        // surface still exists. Make it current once more so teardown can issue
        // GL deletions deterministically, even if the loop returned an error.
        let _ = app.engine.gl_context.make_current(&app.engine.surface);
        if let (Some(state), Some(teardown)) = (app.state.take(), app.teardown.take()) {
            teardown(&mut app.engine, state);
        }
        result?;
        Ok(())
    }
}

/// Event-loop driver for [`Engine::run_with`].
///
/// `setup` is held until the first `RedrawRequested` (where the GL context is
/// guaranteed current) and `state` stores the value it produced afterwards.
struct App<S, G: FnOnce(&mut Engine) -> S, F: FnMut(&mut Engine, &mut S), T: FnOnce(&mut Engine, S)>
{
    engine: Engine,
    setup: Option<G>,
    state: Option<S>,
    frame: F,
    teardown: Option<T>,
    /// Earliest time the next frame may start while the loop is paced.
    next_frame: Instant,
}

impl<S, G, F, T> ApplicationHandler for App<S, G, F, T>
where
    G: FnOnce(&mut Engine) -> S,
    F: FnMut(&mut Engine, &mut S),
    T: FnOnce(&mut Engine, S),
{
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.next_frame = Instant::now() + self.engine.frame_interval;
        if self.engine.uncapped {
            event_loop.set_control_flow(ControlFlow::Poll);
        } else {
            event_loop.set_control_flow(ControlFlow::WaitUntil(self.next_frame));
        }
        self.engine.context.window.request_redraw();
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: winit::window::WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),

            WindowEvent::Resized(size) => {
                self.engine.resize_surface(size.width, size.height);
                self.engine.context.window.request_redraw();
            }

            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                // The event arrives before winit applies the new inner size, so
                // `inner_size()` is still the old physical size. Convert it via
                // the old scale factor to get the new physical size, then treat
                // it exactly like `Resized`.
                let old_scale = self.engine.scale_factor;
                self.engine.scale_factor = scale_factor;
                let size = self.engine.context.window.inner_size();
                let new_size = size
                    .to_logical::<f64>(old_scale)
                    .to_physical::<u32>(scale_factor);
                self.engine.resize_surface(new_size.width, new_size.height);
                self.engine.context.window.request_redraw();
            }

            WindowEvent::Focused(focused) => {
                let input = &mut self.engine.context.input;
                input.focused = focused;
                if !focused {
                    // No release events arrive while unfocused; drop held state
                    // so keys/buttons cannot get stuck.
                    input.clear_held();
                }
                self.engine.context.window.request_redraw();
            }

            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(code) = event.physical_key {
                    let pressed = event.state == ElementState::Pressed;
                    let input = &mut self.engine.context.input;
                    if pressed {
                        input.keys.insert(code);
                    } else {
                        input.keys.remove(&code);
                    }
                    // Escape is intentionally not handled here: the game owns it
                    // (pause / menu navigation). The window close button and the
                    // UI's Quit remain the ways to exit.
                }
            }

            WindowEvent::CursorMoved { position, .. } => {
                self.engine.context.input.mouse_x = position.x as f32;
                self.engine.context.input.mouse_y = position.y as f32;
            }

            WindowEvent::MouseInput { state, button, .. } => {
                let pressed = state == ElementState::Pressed;
                let input = &mut self.engine.context.input;
                match button {
                    MouseButton::Left => input.mouse_left = pressed,
                    MouseButton::Right => input.mouse_right = pressed,
                    _ => {}
                }
            }

            WindowEvent::MouseWheel { delta, .. } => {
                let amount = match delta {
                    winit::event::MouseScrollDelta::LineDelta(_, y) => y,
                    winit::event::MouseScrollDelta::PixelDelta(pos) => pos.y as f32 / 100.0,
                };
                self.engine.scroll += amount;
            }

            WindowEvent::RedrawRequested => {
                // Make the GL context current and clear to a fixed color.
                let _ = self.engine.gl_context.make_current(&self.engine.surface);
                {
                    let gl = &self.engine.context.gl;
                    unsafe {
                        gl.clear_color(0.08, 0.09, 0.12, 1.0);
                        gl.clear(glow::COLOR_BUFFER_BIT);
                    }
                }

                // Run the one-time setup on the first frame (the GL context is
                // current here), then hand its state to the frame callback.
                if self.state.is_none() {
                    if let Some(setup) = self.setup.take() {
                        let state = setup(&mut self.engine);
                        self.state = Some(state);
                    }
                }
                if let Some(state) = self.state.as_mut() {
                    (self.frame)(&mut self.engine, state);
                }

                let _ = self.engine.surface.swap_buffers(&self.engine.gl_context);

                // App code asked to quit: stop the loop so `run_with_teardown`
                // can release GPU resources while the context is still alive.
                if self.engine.exit_requested {
                    event_loop.exit();
                }
            }

            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.engine.uncapped {
            event_loop.set_control_flow(ControlFlow::Poll);
            self.engine.context.window.request_redraw();
            return;
        }

        // Pace redraws: request the next frame only once its deadline is due.
        // With vsync the swap itself already blocks, so `now` is typically past
        // the deadline and the next frame starts immediately.
        let now = Instant::now();
        if now >= self.next_frame {
            self.next_frame = now + self.engine.frame_interval;
            self.engine.context.window.request_redraw();
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(self.next_frame));
    }
}
