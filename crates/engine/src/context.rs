use std::collections::HashSet;

use winit::keyboard::KeyCode;

/// All per-window state is passed explicitly — no globals or mutable statics.
pub struct Context {
    window: winit::window::Window,
    gl: glow::Context,
    input: InputState,
}

/// Snapshot of the current input state. Updated by `Engine`'s event loop.
pub struct InputState {
    pub mouse_x: f32,
    pub mouse_y: f32,
    pub mouse_left: bool,
    pub mouse_right: bool,
    pub keys: HashSet<KeyCode>,
    /// Whether the window currently has keyboard focus. The app pauses
    /// simulation advancement while this is `false`.
    pub focused: bool,
}

impl Default for InputState {
    fn default() -> Self {
        Self {
            mouse_x: 0.0,
            mouse_y: 0.0,
            mouse_left: false,
            mouse_right: false,
            keys: HashSet::new(),
            // Assume focus until the platform tells us otherwise; the first
            // `WindowEvent::Focused` corrects this.
            focused: true,
        }
    }
}

impl InputState {
    /// Forget every held key and mouse button.
    ///
    /// Called when the window loses focus: without a matching release event
    /// the held set would otherwise keep stale keys "stuck" forever.
    pub fn clear_held(&mut self) {
        self.keys.clear();
        self.mouse_left = false;
        self.mouse_right = false;
    }
}

impl Context {
    /// Creates a context from an already-created window and GL context.
    pub fn new(window: winit::window::Window, gl: glow::Context) -> Self {
        Self {
            window,
            gl,
            input: InputState::default(),
        }
    }

    /// The window this context draws to.
    pub fn window(&self) -> &winit::window::Window {
        &self.window
    }

    /// The current GL context.
    pub fn gl(&self) -> &glow::Context {
        &self.gl
    }

    /// The current input snapshot.
    pub fn input(&self) -> &InputState {
        &self.input
    }

    /// Mutable input state, used by the event loop.
    pub fn input_mut(&mut self) -> &mut InputState {
        &mut self.input
    }
}
