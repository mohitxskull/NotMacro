//! The event-loop driver: redraws, frame callbacks and teardown.

use std::time::Instant;

use glow::HasContext;
use glutin::prelude::*;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::keyboard::PhysicalKey;

use super::Engine;
use crate::error::EngineError;

impl Engine {
    /// Owns the winit event loop and invokes `f(&mut engine)` once per frame
    /// (after clearing, before swapping buffers).
    pub fn run<F: FnMut(&mut Engine)>(self, mut f: F) -> Result<(), EngineError> {
        self.run_with(|_engine| (), move |engine, _state| f(engine))
    }

    /// Like [`Engine::run`], but runs `setup` exactly once on the first frame
    /// and passes the value it returns to every `frame` call.
    ///
    /// The setup closure runs inside `RedrawRequested`, after the GL context has
    /// been made current, so it is the correct place to create GPU resources
    /// (renderer, procedural atlas, ...). `frame` is called every frame with the
    /// same state value.
    pub fn run_with<S, G, F>(self, setup: G, frame: F) -> Result<(), EngineError>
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
    ) -> Result<(), EngineError>
    where
        G: FnOnce(&mut Engine) -> S,
        F: FnMut(&mut Engine, &mut S),
        T: FnOnce(&mut Engine, S),
    {
        let event_loop = self
            .event_loop
            .take()
            .ok_or_else(|| EngineError::message("the event loop has already been consumed"))?;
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
        self.engine.context.window().request_redraw();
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
                self.engine.context.window().request_redraw();
            }

            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                // The event arrives before winit applies the new inner size, so
                // `inner_size()` is still the old physical size. Convert it via
                // the old scale factor to get the new physical size, then treat
                // it exactly like `Resized`.
                let old_scale = self.engine.scale_factor;
                self.engine.scale_factor = scale_factor;
                let size = self.engine.context.window().inner_size();
                let new_size = size
                    .to_logical::<f64>(old_scale)
                    .to_physical::<u32>(scale_factor);
                self.engine.resize_surface(new_size.width, new_size.height);
                self.engine.context.window().request_redraw();
            }

            WindowEvent::Focused(focused) => {
                let input = self.engine.context.input_mut();
                input.focused = focused;
                if !focused {
                    // No release events arrive while unfocused; drop held state
                    // so keys/buttons cannot get stuck.
                    input.clear_held();
                }
                self.engine.context.window().request_redraw();
            }

            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(code) = event.physical_key {
                    let pressed = event.state == ElementState::Pressed;
                    let input = self.engine.context.input_mut();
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
                self.engine.context.input_mut().mouse_x = position.x as f32;
                self.engine.context.input_mut().mouse_y = position.y as f32;
            }

            WindowEvent::MouseInput { state, button, .. } => {
                let pressed = state == ElementState::Pressed;
                let input = self.engine.context.input_mut();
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
                    let gl = self.engine.context.gl();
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
            self.engine.context.window().request_redraw();
            return;
        }

        // Pace redraws: request the next frame only once its deadline is due.
        // With vsync the swap itself already blocks, so `now` is typically past
        // the deadline and the next frame starts immediately.
        let now = Instant::now();
        if now >= self.next_frame {
            self.next_frame = now + self.engine.frame_interval;
            self.engine.context.window().request_redraw();
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(self.next_frame));
    }
}
