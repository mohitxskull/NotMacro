//! Application shell for the playable binary: engine setup, the per-frame
//! loop, the screen-state machine and the input/render/HUD helpers it drives.

mod assets;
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

use notmacro_engine::prelude::Engine;

/// Builds the engine and runs the NotMacro RTS frame loop until the window
/// closes.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let engine = Engine::new()?;
    engine.run_with_teardown(setup::setup, frame::frame, |engine, state| {
        state.shutdown(engine);
    })?;
    Ok(())
}
