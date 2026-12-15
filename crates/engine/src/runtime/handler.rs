//! Composable frame/event handler API for the runtime.
//!
//! [`EngineHandler`] is the extension point: the runtime owns the window and
//! event loop, while a handler receives setup, every frame (with its delta
//! time) and an engine-owned view of the platform events. Implementations do
//! not have to depend on winit's types beyond [`KeyCode`].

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

/// Engine-owned view of the platform events the runtime dispatches.
///
/// Handlers can react to these without naming winit's `WindowEvent`; the
/// runtime has already applied its own default handling (input snapshot,
/// surface resize, ...) before calling [`EngineHandler::event`].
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
    },
    /// A mouse button was pressed or released.
    MouseInput {
        /// Button that changed.
        button: MouseButton,
        /// `true` on press, `false` on release.
        pressed: bool,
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{EngineEvent, FrameContext, MouseButton};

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
        };
        assert_eq!(event, event.clone());
        assert_ne!(
            event,
            EngineEvent::MouseInput {
                button: MouseButton::Left,
                pressed: false,
            }
        );
    }
}
