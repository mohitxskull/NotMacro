//! Runtime configuration: window, presentation and frame pacing.

use std::time::Duration;

use winit::dpi::LogicalSize;

/// Configuration for [`Engine::with_config`](super::Engine::with_config).
///
/// Every field has a default matching the historical `Engine::new` behaviour,
/// so `EngineConfig::default()` is a drop-in replacement for it.
#[derive(Clone, Debug, PartialEq)]
pub struct EngineConfig {
    /// Window title.
    pub title: String,
    /// Logical window size in pixels (clamped to at least 1x1).
    pub inner_size: (u32, u32),
    /// Whether vsync is requested on the window surface.
    pub vsync: bool,
    /// RGBA colour the runtime clears to before each frame (clamped to 0..=1).
    pub clear_color: [f32; 4],
    /// Target frames per second, or `None` to run uncapped.
    pub frame_rate: Option<f64>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            title: "NotMacro".to_owned(),
            inner_size: (1280, 720),
            vsync: true,
            clear_color: [0.08, 0.09, 0.12, 1.0],
            frame_rate: Some(60.0),
        }
    }
}

impl EngineConfig {
    /// Creates the default configuration.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the window title.
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    /// Sets the logical window size.
    pub fn with_inner_size(mut self, width: u32, height: u32) -> Self {
        self.inner_size = (width, height);
        self
    }

    /// Enables or disables vsync.
    pub fn with_vsync(mut self, vsync: bool) -> Self {
        self.vsync = vsync;
        self
    }

    /// Sets the per-frame clear colour.
    pub fn with_clear_color(mut self, color: [f32; 4]) -> Self {
        self.clear_color = color;
        self
    }

    /// Sets the target frame rate.
    pub fn with_frame_rate(mut self, frames_per_second: f64) -> Self {
        self.frame_rate = Some(frames_per_second);
        self
    }

    /// Runs the loop as fast as possible.
    pub fn uncapped(mut self) -> Self {
        self.frame_rate = None;
        self
    }

    /// The window's logical size as winit's size type.
    pub(super) fn logical_size(&self) -> LogicalSize<u32> {
        LogicalSize::new(self.inner_size.0, self.inner_size.1)
    }

    /// Target frame interval, or `None` when uncapped.
    pub(super) fn frame_interval(&self) -> Option<Duration> {
        self.frame_rate.and_then(frame_interval_for)
    }

    /// Clamps every field into a usable range.
    pub(super) fn sanitized(mut self) -> Self {
        self.inner_size = (self.inner_size.0.max(1), self.inner_size.1.max(1));
        if let Some(rate) = self.frame_rate {
            if !rate.is_finite() || rate <= 0.0 {
                self.frame_rate = Some(60.0);
            }
        }
        for channel in &mut self.clear_color {
            *channel = if channel.is_finite() {
                channel.clamp(0.0, 1.0)
            } else {
                0.0
            };
        }
        self
    }
}

/// A frame interval for `rate`, or `None` when the rate is unusable.
///
/// `Duration::from_secs_f64` panics when `1 / rate` is not representable (an
/// extremely small positive rate) and yields zero for an enormous one (a busy
/// spin), so both ends are rejected instead of guessed at.
pub(super) fn frame_interval_for(rate: f64) -> Option<Duration> {
    if !rate.is_finite() || rate <= 0.0 {
        return None;
    }
    let interval = Duration::try_from_secs_f64(1.0 / rate).ok()?;
    (!interval.is_zero()).then_some(interval)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_rates_that_cannot_be_represented_are_rejected() {
        assert_eq!(
            frame_interval_for(60.0),
            Some(Duration::from_secs_f64(1.0 / 60.0))
        );
        // `Duration::from_secs_f64` would panic on this one.
        assert_eq!(frame_interval_for(1e-300), None);
        // A huge rate rounds the interval to zero: a busy spin, not a cap.
        assert_eq!(frame_interval_for(f64::MAX), None);
        assert_eq!(frame_interval_for(0.0), None);
        assert_eq!(frame_interval_for(-1.0), None);
        assert_eq!(frame_interval_for(f64::NAN), None);
    }

    #[test]
    fn defaults_match_the_historical_runtime() {
        let config = EngineConfig::default();
        assert_eq!(config.title, "NotMacro");
        assert_eq!(config.inner_size, (1280, 720));
        assert!(config.vsync);
        assert_eq!(config.frame_rate, Some(60.0));
    }

    #[test]
    fn sanitize_clamps_every_field() {
        let config = EngineConfig::new()
            .with_inner_size(0, 0)
            .with_frame_rate(f64::NAN)
            .with_clear_color([2.0, -1.0, f32::NAN, 0.5])
            .sanitized();
        assert_eq!(config.inner_size, (1, 1));
        assert_eq!(config.frame_rate, Some(60.0));
        assert_eq!(config.clear_color, [1.0, 0.0, 0.0, 0.5]);
    }

    #[test]
    fn uncapped_has_no_frame_interval() {
        let config = EngineConfig::new().uncapped();
        assert!(config.frame_interval().is_none());
        assert!(EngineConfig::default().frame_interval().is_some());
    }
}
