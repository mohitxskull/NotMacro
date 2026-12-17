//! Application shell for the playable binary: engine setup, the per-frame
//! loop, the screen-state machine and the input/render/HUD helpers it drives.
//!
//! The app is driven through [`EngineHandler`]: the engine forwards every
//! modeled platform event to [`AppHandler::event`], which appends the input
//! transitions to a bounded ordered queue. [`AppHandler::frame`] drains that
//! queue exactly once per frame, so a key or click that starts and ends
//! between two frames is never lost.

mod assets;
mod events;
mod frame;
mod hud;
mod input;
mod overlays;
mod persistence_ui;
mod presentation;
mod render;
mod screen;
mod setup;
mod state;
mod ui;

pub(crate) use state::{AppState, TILE};

use notmacro_engine::prelude::{Engine, EngineEvent, EngineHandler, FrameContext};

use events::{InputEvent, InputQueue};

/// Owns the app state and the transitions queued since the last frame.
struct AppHandler {
    state: Option<AppState>,
    queue: InputQueue,
}

impl AppHandler {
    fn new() -> Self {
        Self {
            state: None,
            queue: InputQueue::new(),
        }
    }
}

impl EngineHandler for AppHandler {
    fn setup(&mut self, engine: &mut Engine) {
        self.state = Some(setup::setup(engine));
    }

    fn event(&mut self, _engine: &mut Engine, event: &EngineEvent) {
        let Some(input) = InputEvent::from_engine(event) else {
            return;
        };
        if matches!(input, InputEvent::Focused(false)) {
            // Held keys and buttons are cleared by the engine; queued
            // transitions from before the focus change are no longer valid.
            // Cancel the gesture here, not when the marker is drained: post-
            // focus events can overflow the queue and evict the marker.
            if let Some(state) = self.state.as_mut() {
                state.drag_start = None;
            }
            self.queue.clear();
        }
        self.queue.push(input);
    }

    fn frame(&mut self, engine: &mut Engine, _frame: &FrameContext) {
        if let Some(state) = self.state.as_mut() {
            frame::update(engine, state, &mut self.queue);
        }
    }

    fn teardown(&mut self, engine: &mut Engine) {
        if let Some(state) = self.state.take() {
            state.shutdown(engine);
        }
    }
}

/// Builds the engine and runs the NotMacro RTS frame loop until the window
/// closes.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let engine = Engine::new()?;
    engine.run_handler(AppHandler::new())?;
    Ok(())
}
