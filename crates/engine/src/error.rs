//! The engine's unified error type.

use crate::persistence::PersistenceError;

/// Everything that can fail while creating or driving the engine.
///
/// Setup code (windowing, GL context/surface creation, renderer and resource
/// construction) returns this instead of ad-hoc `String`s or boxed errors, so a
/// caller can inspect the failure and convert it once at the application
/// boundary.
///
/// The error is `Send + Sync`, so it can cross thread boundaries (worker
/// threads, channel results, async tasks). Platform errors are wrapped in
/// dedicated variants, and GPU failures have structured variants rather than a
/// single formatted string.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// The windowing event loop could not be created.
    #[cfg(feature = "window")]
    #[error("failed to create the event loop: {0}")]
    EventLoop(#[from] winit::error::EventLoopError),
    /// No window was produced by the display builder.
    #[cfg(feature = "window")]
    #[error("failed to create a window")]
    Window,
    /// No usable OpenGL configuration exists on this display.
    #[cfg(feature = "window")]
    #[error("no usable OpenGL configuration is available")]
    NoGlConfig,
    /// The window handle could not be obtained.
    #[cfg(feature = "window")]
    #[error("failed to obtain the window handle: {0}")]
    WindowHandle(#[from] raw_window_handle::HandleError),
    /// GL context, surface or swap-chain creation failed.
    #[cfg(feature = "window")]
    #[error("OpenGL context error: {0}")]
    Glutin(#[from] glutin::error::Error),
    /// A platform error that has no dedicated variant.
    ///
    /// The message is owned because several platform error types are not
    /// `Send + Sync` and cannot be stored in a transportable engine error.
    #[cfg(feature = "window")]
    #[error("{message}")]
    Platform {
        /// Human-readable platform error.
        message: String,
    },
    /// A shader failed to compile.
    #[error("{stage} shader failed to compile: {log}")]
    ShaderCompile {
        /// Shader stage (`"vertex"` or `"fragment"`).
        stage: &'static str,
        /// Driver info log.
        log: String,
    },
    /// A shader program failed to link.
    #[error("shader program failed to link: {log}")]
    ProgramLink {
        /// Driver info log.
        log: String,
    },
    /// A texture could not be created or uploaded.
    #[error("texture error: {message}")]
    Texture {
        /// What went wrong.
        message: String,
    },
    /// A framebuffer was not complete.
    #[error("framebuffer incomplete (status 0x{status:X})")]
    FramebufferIncomplete {
        /// Raw GL framebuffer status.
        status: u32,
    },
    /// A GPU resource could not be created.
    ///
    /// Kept for callers that have only a free-form message; prefer the
    /// structured variants above.
    #[error("{0}")]
    Resource(String),
    /// Persistence encoding or decoding failed.
    #[error(transparent)]
    Persistence(#[from] PersistenceError),
    /// A third-party setup error with no dedicated variant.
    #[error(transparent)]
    Other(#[from] Box<dyn std::error::Error + Send + Sync>),
}

impl EngineError {
    /// Creates a resource/setup error from a message.
    pub fn message(message: impl Into<String>) -> Self {
        Self::Resource(message.into())
    }

    /// Creates a texture error from a message.
    pub fn texture(message: impl Into<String>) -> Self {
        Self::Texture {
            message: message.into(),
        }
    }

    /// Creates a platform error from a message.
    #[cfg(feature = "window")]
    pub fn platform(message: impl Into<String>) -> Self {
        Self::Platform {
            message: message.into(),
        }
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

#[cfg(test)]
mod tests {
    use super::EngineError;

    #[test]
    fn error_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<EngineError>();
    }

    #[test]
    fn other_accepts_a_send_sync_boxed_error() {
        let boxed: Box<dyn std::error::Error + Send + Sync> = "boom".into();
        let error = EngineError::from(boxed);
        assert!(matches!(error, EngineError::Other(_)));
    }
}
