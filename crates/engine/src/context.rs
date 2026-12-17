use std::collections::HashSet;
use std::marker::PhantomData;

use winit::keyboard::KeyCode;

/// All per-window state is passed explicitly — no globals or mutable statics.
///
/// The context is pinned to the thread that created the window and GL context:
/// the hidden `PhantomData<*mut ()>` makes it `!Send + !Sync`, so neither it nor
/// the [`GlContext`] capability token it hands out can be moved to, or shared
/// with, another thread.
pub struct Context {
    window: winit::window::Window,
    gl: glow::Context,
    input: InputState,
    /// Pins `Context` (and every `GlContext` borrowed from it) to one thread.
    _thread_bound: PhantomData<*mut ()>,
}

/// Capability token for the thread that owns the live GL context.
///
/// Every GPU entry point that needs a current context should take one of these
/// instead of a bare `&glow::Context`. It can only be created by
/// [`Context::gl_context`], and because it borrows a [`Context`] (which is
/// `!Send + !Sync`) it is itself `!Send + !Sync`: safe code cannot carry it to a
/// thread that has no current context.
pub struct GlContext<'a> {
    context: &'a Context,
}

impl<'a> GlContext<'a> {
    /// The underlying `glow` context.
    pub fn glow(&self) -> &glow::Context {
        &self.context.gl
    }
}

impl std::ops::Deref for GlContext<'_> {
    type Target = glow::Context;

    fn deref(&self) -> &glow::Context {
        &self.context.gl
    }
}

/// Snapshot of the current input state. Updated by `Engine`'s event loop.
///
/// This is the *held-state* view: what is down right now and where the cursor
/// is. Use it for continuous controls (panning, zoom keys) and immediate-mode
/// UI. It is not an edge source: a press and release that both happen between
/// two frames collapse into a one-frame latched press here. For ordered
/// transitions (taps, press-time pointer positions and modifiers, wheel and
/// focus changes) consume [`EngineEvent`](crate::runtime::EngineEvent) through
/// [`EngineHandler`](crate::runtime::EngineHandler) instead.
pub struct InputState {
    /// Cursor X position in window pixels.
    pub mouse_x: f32,
    /// Cursor Y position in window pixels.
    pub mouse_y: f32,
    /// Whether the primary (left) mouse button is held.
    pub mouse_left: bool,
    /// Whether the secondary (right) mouse button is held.
    pub mouse_right: bool,
    /// Every physical key currently held.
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
            // `WindowEvent::Focused` corrects it.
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
    pub(crate) fn new(window: winit::window::Window, gl: glow::Context) -> Self {
        Self {
            window,
            gl,
            input: InputState::default(),
            _thread_bound: PhantomData,
        }
    }

    /// The window this context draws to.
    pub fn window(&self) -> &winit::window::Window {
        &self.window
    }

    /// The current GL context.
    ///
    /// Prefer [`Context::gl_context`] in new GPU code: the bare reference does
    /// not carry the thread guarantee.
    pub fn gl(&self) -> &glow::Context {
        &self.gl
    }

    /// Borrow the GL context through a thread-bound capability token.
    pub fn gl_context(&self) -> GlContext<'_> {
        GlContext { context: self }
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
