//! The engine's unified error type.

use crate::persistence::PersistenceError;

/// Everything that can fail while creating or driving the engine.
///
/// Setup code (windowing, GL context/surface creation, renderer and resource
/// construction) returns this instead of ad-hoc `String`s or boxed errors, so a
/// caller can inspect the failure and convert it once at the application
/// boundary.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// The windowing event loop could not be created.
    #[error("failed to create the event loop: {0}")]
    EventLoop(#[from] winit::error::EventLoopError),
    /// No window was produced by the display builder.
    #[error("failed to create a window")]
    Window,
    /// The window handle could not be obtained.
    #[error("failed to obtain the window handle: {0}")]
    WindowHandle(#[from] raw_window_handle::HandleError),
    /// GL context, surface or swap-chain creation failed.
    #[error("OpenGL context error: {0}")]
    Glutin(#[from] glutin::error::Error),
    /// A shader, texture, target or other GPU resource could not be created.
    #[error("{0}")]
    Resource(String),
    /// Persistence encoding or decoding failed.
    #[error(transparent)]
    Persistence(#[from] PersistenceError),
    /// A third-party setup error with no dedicated variant.
    #[error(transparent)]
    Other(#[from] Box<dyn std::error::Error>),
}

impl EngineError {
    /// Creates a resource/setup error from a message.
    pub fn message(message: impl Into<String>) -> Self {
        Self::Resource(message.into())
    }
}

impl From<String> for EngineError {
    fn from(message: String) -> Self {
        Self::Resource(message)
    }
}

impl From<&str> for EngineError {
    fn from(message: &str) -> Self {
        Self::Resource(message.to_owned())
    }
}
