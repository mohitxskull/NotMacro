//! The event-loop driver: redraws, frame callbacks, events and teardown.

use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::time::Instant;

use glow::HasContext;
use glutin::prelude::*;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton as WinitMouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::keyboard::{ModifiersState, PhysicalKey};

use super::buttons::ButtonLatch;
use super::handler::ClosureHandler;
use super::{Engine, EngineEvent, EngineHandler, FrameContext, Modifiers, MouseButton};
use crate::error::EngineError;

impl Engine {
    /// Runs the event loop, invoking `f` once per frame.
    ///
    /// This is the historical closure API; [`Engine::run_handler`] is the
    /// composable one.
    pub fn run<F: FnMut(&mut Engine)>(self, mut f: F) -> Result<(), EngineError> {
        self.run_with(|_engine| (), move |engine, _state| f(engine))
    }

    /// Like [`Engine::run`], but runs `setup` exactly once on the first frame
    /// and passes the value it returns to every `frame` call.
    ///
    /// The setup closure runs inside `RedrawRequested`, after the GL context
    /// has been made current, so it is the correct place to create GPU
    /// resources (renderer, procedural atlas, ...).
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
    /// The frame callback receives no timing; use
    /// [`Engine::run_with_frame_teardown`] when delta time is needed.
    pub fn run_with_teardown<S, G, F, T>(
        self,
        setup: G,
        mut frame: F,
        teardown: T,
    ) -> Result<(), EngineError>
    where
        G: FnOnce(&mut Engine) -> S,
        F: FnMut(&mut Engine, &mut S),
        T: FnOnce(&mut Engine, S),
    {
        self.run_handler(ClosureHandler {
            setup: Some(setup),
            state: None,
            frame: move |engine: &mut Engine, state: &mut S, _frame: &FrameContext| {
                frame(engine, state)
            },
            teardown: Some(teardown),
        })
    }

    /// Like [`Engine::run_with`], but the frame callback also receives the
    /// [`FrameContext`] (delta time, elapsed time, frame index).
    pub fn run_with_frame<S, G, F>(self, setup: G, frame: F) -> Result<(), EngineError>
    where
        G: FnOnce(&mut Engine) -> S,
        F: FnMut(&mut Engine, &mut S, &FrameContext),
    {
        self.run_with_frame_teardown(setup, frame, |_engine, _state| ())
    }

    /// The full closure API: setup, timed frames and teardown.
    pub fn run_with_frame_teardown<S, G, F, T>(
        self,
        setup: G,
        frame: F,
        teardown: T,
    ) -> Result<(), EngineError>
    where
        G: FnOnce(&mut Engine) -> S,
        F: FnMut(&mut Engine, &mut S, &FrameContext),
        T: FnOnce(&mut Engine, S),
    {
        self.run_handler(ClosureHandler {
            setup: Some(setup),
            state: None,
            frame,
            teardown: Some(teardown),
        })
    }

    /// Runs the event loop driven by a composable [`EngineHandler`].
    ///
    /// The handler owns its state: the runtime calls `setup` once, `frame` per
    /// redraw, `event` for every modeled platform event, and `teardown` once
    /// after the loop stops (while the GL context is still current).
    pub fn run_handler<H: EngineHandler>(mut self, handler: H) -> Result<(), EngineError> {
        let event_loop = self
            .event_loop
            .take()
            .ok_or_else(|| EngineError::message("the event loop has already been consumed"))?;
        let now = Instant::now();
        let mut app = App {
            engine: self,
            handler,
            setup_done: false,
            frame_index: 0,
            started: now,
            last_frame: now,
            next_frame: now,
            buttons: ButtonLatch::default(),
            modifiers: Modifiers::default(),
        };
        let result = catch_unwind(AssertUnwindSafe({
            let app = &mut app;
            move || event_loop.run_app(app)
        }));

        // Make the context current once more so teardown can issue GL
        // deletions deterministically even after an error or a panic; skip it
        // when that fails, since deleting without a context is undefined.
        if app
            .engine
            .gl_context
            .make_current(&app.engine.surface)
            .is_ok()
            && app.setup_done
        {
            app.handler.teardown(&mut app.engine);
        }
        match result {
            Ok(result) => result?,
            Err(payload) => resume_unwind(payload),
        }
        Ok(())
    }
}

/// Event-loop driver for [`Engine::run_handler`].
struct App<H: EngineHandler> {
    engine: Engine,
    handler: H,
    setup_done: bool,
    frame_index: u64,
    started: Instant,
    last_frame: Instant,
    /// Earliest time the next frame may start while the loop is paced.
    next_frame: Instant,
    /// Left/right mouse buttons with their one-frame press latch: a
    /// press+release between two frames is still seen by the *snapshot*.
    ///
    /// The latch only feeds [`InputState`](crate::context::InputState); the
    /// [`EngineEvent`] stream always reports the real transitions.
    buttons: ButtonLatch,
    /// Modifier state at the latest `ModifiersChanged`, attached to mouse
    /// button events so a consumer sees the state at press time.
    modifiers: Modifiers,
}

impl<H: EngineHandler> App<H> {
    /// Expose a press no frame has observed yet as held for this frame; the
    /// real release is applied after it.
    fn sync_buttons(&mut self) {
        let input = self.engine.context.input_mut();
        input.mouse_left = self.buttons.effective(0);
        input.mouse_right = self.buttons.effective(1);
    }
}

impl<H: EngineHandler> ApplicationHandler for App<H> {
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
        let mut dispatched: Option<EngineEvent> = None;
        match event {
            WindowEvent::CloseRequested => {
                event_loop.exit();
                dispatched = Some(EngineEvent::CloseRequested);
            }

            WindowEvent::Resized(size) => {
                self.engine.resize_surface(size.width, size.height);
                self.engine.window().request_redraw();
                dispatched = Some(EngineEvent::Resized {
                    width: size.width,
                    height: size.height,
                });
            }

            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                // The event arrives before winit applies the new inner size, so
                // convert the old physical size through the scale factors and
                // treat it exactly like `Resized`.
                let old_scale = self.engine.scale_factor;
                self.engine.scale_factor = scale_factor;
                let size = self.engine.window().inner_size();
                let new_size = size
                    .to_logical::<f64>(old_scale)
                    .to_physical::<u32>(scale_factor);
                self.engine.resize_surface(new_size.width, new_size.height);
                self.engine.window().request_redraw();
                dispatched = Some(EngineEvent::ScaleFactorChanged { scale_factor });
            }

            WindowEvent::Focused(focused) => {
                self.buttons.release_all();
                let input = self.engine.context.input_mut();
                input.focused = focused;
                if !focused {
                    // No release events arrive while unfocused; drop held state
                    // so keys/buttons cannot get stuck.
                    input.clear_held();
                }
                self.engine.window().request_redraw();
                dispatched = Some(EngineEvent::Focused(focused));
            }

            WindowEvent::ModifiersChanged(modifiers) => {
                let state: ModifiersState = modifiers.state();
                self.modifiers = Modifiers {
                    shift: state.shift_key(),
                    control: state.control_key(),
                    alt: state.alt_key(),
                    super_key: state.super_key(),
                };
                dispatched = Some(EngineEvent::ModifiersChanged {
                    shift: self.modifiers.shift,
                    control: self.modifiers.control,
                    alt: self.modifiers.alt,
                    super_key: self.modifiers.super_key,
                });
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
                    dispatched = Some(EngineEvent::KeyboardInput {
                        key: code,
                        pressed,
                        repeat: event.repeat,
                    });
                    // Escape is intentionally not handled here: the game owns it
                    // (pause / menu navigation).
                }
            }

            WindowEvent::CursorMoved { position, .. } => {
                let input = self.engine.context.input_mut();
                input.mouse_x = position.x as f32;
                input.mouse_y = position.y as f32;
                dispatched = Some(EngineEvent::CursorMoved {
                    x: position.x as f32,
                    y: position.y as f32,
                });
            }

            WindowEvent::MouseInput { state, button, .. } => {
                let pressed = state == ElementState::Pressed;
                let (mapped, index) = match button {
                    WinitMouseButton::Left => (MouseButton::Left, Some(0)),
                    WinitMouseButton::Right => (MouseButton::Right, Some(1)),
                    _ => (MouseButton::Other, None),
                };
                if let Some(index) = index {
                    self.buttons.record(index, pressed);
                    self.sync_buttons();
                }
                // The cursor snapshot is the position at the time of this
                // button event: `CursorMoved` updates it in platform order.
                let input = self.engine.context.input();
                dispatched = Some(EngineEvent::MouseInput {
                    button: mapped,
                    pressed,
                    x: input.mouse_x,
                    y: input.mouse_y,
                    modifiers: self.modifiers,
                });
            }

            WindowEvent::MouseWheel { delta, .. } => {
                let amount = match delta {
                    winit::event::MouseScrollDelta::LineDelta(_, y) => y,
                    winit::event::MouseScrollDelta::PixelDelta(pos) => pos.y as f32 / 100.0,
                };
                self.engine.scroll += amount;
                dispatched = Some(EngineEvent::MouseWheel { delta: amount });
            }

            WindowEvent::RedrawRequested => {
                // Without a current context every GL call below is undefined
                // and the swap would fail, so skip this frame instead.
                if self
                    .engine
                    .gl_context
                    .make_current(&self.engine.surface)
                    .is_err()
                {
                    return;
                }
                {
                    let [r, g, b, a] = self.engine.clear_color;
                    let gl = self.engine.gl();
                    unsafe {
                        gl.clear_color(r, g, b, a);
                        gl.clear(glow::COLOR_BUFFER_BIT);
                    }
                }

                // One-time setup on the first frame, where the GL context is
                // current. Its state is owned by the handler.
                if !self.setup_done {
                    self.handler.setup(&mut self.engine);
                    self.setup_done = true;
                    self.last_frame = Instant::now();
                }

                let now = Instant::now();
                let frame = FrameContext {
                    delta: now.saturating_duration_since(self.last_frame),
                    elapsed: now.saturating_duration_since(self.started),
                    frame_index: self.frame_index,
                };
                self.last_frame = now;
                self.frame_index = self.frame_index.wrapping_add(1);

                self.handler.frame(&mut self.engine, &frame);

                let _ = self.engine.surface.swap_buffers(&self.engine.gl_context);
                // The frame has seen the latched press; from now on the
                // snapshot reflects the physical button state again.
                self.buttons.frame_seen();
                self.sync_buttons();

                // App code asked to quit: stop the loop so teardown can release
                // GPU resources while the context is still alive.
                if self.engine.exit_requested {
                    event_loop.exit();
                }
            }

            _ => {}
        }

        if let Some(event) = dispatched {
            self.handler.event(&mut self.engine, &event);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.engine.uncapped {
            event_loop.set_control_flow(ControlFlow::Poll);
            self.engine.window().request_redraw();
            return;
        }

        // Pace redraws: request the next frame only once its deadline is due.
        // With vsync the swap itself already blocks, so `now` is typically past
        // the deadline and the next frame starts immediately.
        let now = Instant::now();
        if now >= self.next_frame {
            self.next_frame = now + self.engine.frame_interval;
            self.engine.window().request_redraw();
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(self.next_frame));
    }
}
