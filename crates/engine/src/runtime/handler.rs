//! Composable frame/event handler API for the runtime.
//!
//! [`EngineHandler`] is the extension point: the runtime owns the window and
//! event loop, while a handler receives setup, every frame (with its delta
//! time) and an engine-owned view of the platform events. Implementations do
//! not have to depend on winit's types beyond [`KeyCode`].
//!
//! # Input: snapshot and transition stream
//!
//! The runtime maintains two views of input, for two different jobs:
//!
//! - [`InputState`](crate::context::InputState) is the *held-state snapshot*:
//!   which keys and buttons are down now, plus the latest cursor position. It
//!   is the right source for continuous controls (panning, zoom keys) and for
//!   immediate-mode UI that only cares about the current pointer.
//! - [`EngineEvent`] is the *ordered transition stream*: every press, release,
//!   move, wheel and focus change, in platform order. It is the right source
//!   for edges, because a tap that starts and ends between two frames never
//!   appears in the snapshot but is still one press and one release here.
//!
//! The mouse-button latch that keeps a fast press visible in the snapshot is
//! deliberately absent from the stream: the stream carries the real
//! transitions, never a synthetic press.

use std::time::Duration;

use winit::keyboard::KeyCode;

use super::Engine;

/// Timing for one frame, passed to [`EngineHandler::frame`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameContext {
    /// Time since the previous frame.
    pub delta: Duration,
    /// Time since the runtime started.
    pub elapsed: Duration,
    /// Monotonic frame counter, starting at zero.
    pub frame_index: u64,
}

impl FrameContext {
    /// Frame delta in seconds, convenient for simulation code.
    pub fn delta_seconds(&self) -> f64 {
        self.delta.as_secs_f64()
    }

    /// Frame delta in seconds as `f32`.
    pub fn delta_seconds_f32(&self) -> f32 {
        self.delta.as_secs_f32()
    }
}

/// Mouse buttons the runtime tracks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    /// Primary (left) button.
    Left,
    /// Secondary (right) button.
    Right,
    /// Any other button.
    Other,
}

/// Modifier keys held at the moment an input event was generated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    /// Shift is held.
    pub shift: bool,
    /// Control is held.
    pub control: bool,
    /// Alt is held.
    pub alt: bool,
    /// Super (Windows/Command) is held.
    pub super_key: bool,
}

/// Engine-owned view of the platform events the runtime dispatches.
///
/// Handlers can react to these without naming winit's `WindowEvent`; the
/// runtime has already applied its own default handling (input snapshot,
/// surface resize, ...) before calling [`EngineHandler::event`].
///
/// The stream is ordered and complete: a press and its release both arrive
/// even if they happened between two frames. Positions are in window pixels
/// with the origin at the top-left, and modifier state is captured when the
/// event is generated, not when the handler processes it.
#[derive(Clone, Debug, PartialEq)]
pub enum EngineEvent {
    /// The window close button was pressed.
    CloseRequested,
    /// The drawable area changed size.
    Resized {
        /// New width in pixels.
        width: u32,
        /// New height in pixels.
        height: u32,
    },
    /// The window's DPI scale factor changed.
    ScaleFactorChanged {
        /// New scale factor.
        scale_factor: f64,
    },
    /// The window gained or lost keyboard focus.
    Focused(bool),
    /// A physical key was pressed or released.
    KeyboardInput {
        /// Physical key code.
        key: KeyCode,
        /// `true` on press, `false` on release.
        pressed: bool,
        /// `true` for an OS auto-repeat, `false` for a real transition.
        repeat: bool,
    },
    /// A mouse button was pressed or released.
    MouseInput {
        /// Button that changed.
        button: MouseButton,
        /// `true` on press, `false` on release.
        pressed: bool,
        /// Cursor X in window pixels when the button changed.
        x: f32,
        /// Cursor Y in window pixels when the button changed.
        y: f32,
        /// Modifier state when the button changed.
        modifiers: Modifiers,
    },
    /// The cursor moved.
    CursorMoved {
        /// Cursor X in window pixels.
        x: f32,
        /// Cursor Y in window pixels.
        y: f32,
    },
    /// The mouse wheel moved by `delta` lines.
    MouseWheel {
        /// Accumulated wheel delta for this event.
        delta: f32,
    },
    /// The modifier-key state changed.
    ModifiersChanged {
        /// Shift is held.
        shift: bool,
        /// Control is held.
        control: bool,
        /// Alt is held.
        alt: bool,
        /// Super (Windows/Command) is held.
        super_key: bool,
    },
}

/// A composable application driver.
///
/// The runtime calls [`setup`](EngineHandler::setup) once before the first
/// frame, [`frame`](EngineHandler::frame) once per redraw, [`event`](EngineHandler::event)
/// for every platform event it models, and [`teardown`](EngineHandler::teardown)
/// once after the loop stops (while the GL context is still current).
///
/// A plain `FnMut(&mut Engine, &FrameContext)` also implements this trait.
pub trait EngineHandler {
    /// Runs once before the first frame. GPU resources can be created here.
    fn setup(&mut self, _engine: &mut Engine) {}

    /// Runs once per frame.
    fn frame(&mut self, engine: &mut Engine, frame: &FrameContext);

    /// Runs for every platform event the runtime models.
    fn event(&mut self, _engine: &mut Engine, _event: &EngineEvent) {}

    /// Runs once after the loop stops, while the GL context is still current.
    fn teardown(&mut self, _engine: &mut Engine) {}
}

impl<F> EngineHandler for F
where
    F: FnMut(&mut Engine, &FrameContext),
{
    fn frame(&mut self, engine: &mut Engine, frame: &FrameContext) {
        self(engine, frame);
    }
}

/// Adapter that keeps the historical closure API working on top of
/// [`EngineHandler`].
pub(super) struct ClosureHandler<S, G, F, T> {
    pub(super) setup: Option<G>,
    pub(super) state: Option<S>,
    pub(super) frame: F,
    pub(super) teardown: Option<T>,
}

impl<S, G, F, T> EngineHandler for ClosureHandler<S, G, F, T>
where
    G: FnOnce(&mut Engine) -> S,
    F: FnMut(&mut Engine, &mut S, &FrameContext),
    T: FnOnce(&mut Engine, S),
{
    fn setup(&mut self, engine: &mut Engine) {
        if let Some(setup) = self.setup.take() {
            self.state = Some(setup(engine));
        }
    }

    fn frame(&mut self, engine: &mut Engine, frame: &FrameContext) {
        if let Some(state) = self.state.as_mut() {
            (self.frame)(engine, state, frame);
        }
    }

    fn teardown(&mut self, engine: &mut Engine) {
        if let (Some(state), Some(teardown)) = (self.state.take(), self.teardown.take()) {
            teardown(engine, state);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{EngineEvent, FrameContext, Modifiers, MouseButton};

    #[test]
    fn frame_context_converts_delta() {
        let frame = FrameContext {
            delta: Duration::from_millis(16),
            elapsed: Duration::from_secs(1),
            frame_index: 7,
        };
        assert!((frame.delta_seconds() - 0.016).abs() < 1e-9);
        assert!((frame.delta_seconds_f32() - 0.016).abs() < 1e-6);
        assert_eq!(frame.frame_index, 7);
    }

    #[test]
    fn events_are_comparable_engine_owned_values() {
        let event = EngineEvent::MouseInput {
            button: MouseButton::Left,
            pressed: true,
            x: 10.0,
            y: 20.0,
            modifiers: Modifiers::default(),
        };
        assert_eq!(event, event.clone());
        assert_ne!(
            event,
            EngineEvent::MouseInput {
                button: MouseButton::Left,
                pressed: false,
                x: 10.0,
                y: 20.0,
                modifiers: Modifiers::default(),
            }
        );
    }

    #[test]
    fn a_keyboard_event_carries_the_repeat_flag() {
        let tap = EngineEvent::KeyboardInput {
            key: winit::keyboard::KeyCode::F3,
            pressed: true,
            repeat: false,
        };
        let repeat = EngineEvent::KeyboardInput {
            key: winit::keyboard::KeyCode::F3,
            pressed: true,
            repeat: true,
        };
        assert_ne!(tap, repeat, "auto-repeat must stay distinguishable");
    }

    #[test]
    fn a_mouse_event_carries_the_press_position_and_modifiers() {
        let event = EngineEvent::MouseInput {
            button: MouseButton::Right,
            pressed: true,
            x: 64.0,
            y: 32.0,
            modifiers: Modifiers {
                shift: true,
                ..Modifiers::default()
            },
        };
        match event {
            EngineEvent::MouseInput {
                x, y, modifiers, ..
            } => {
                assert_eq!((x, y), (64.0, 32.0));
                assert!(modifiers.shift);
                assert!(!modifiers.control);
            }
            _ => unreachable!(),
        }
    }
}
