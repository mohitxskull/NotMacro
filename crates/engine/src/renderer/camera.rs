//! Orthographic 2D camera and its screen/world math.

use glam::{Mat4, Vec2, Vec4};

/// Highest level-of-detail bucket returned by [`Camera2D::lod`].
///
/// LOD buckets run `0..=MAX_LOD`, from full detail to the coarsest view.
pub(crate) const MAX_LOD: u8 = 2;

/// Orthographic 2D camera with optional integer pixel snapping.
#[derive(Clone, Copy, Debug)]
pub struct Camera2D {
    /// World-space point at the centre of the screen (Y-down).
    position: Vec2,
    /// Pixels per world unit. Larger = zoomed in.
    zoom: f32,
    /// View rotation in radians (counter-clockwise in world space).
    rotation: f32,
    /// Round zoom to whole pixels-per-unit and snap the camera centre to the
    /// device-pixel grid for crisp pixel art.
    integer_scaling: bool,
}

impl Default for Camera2D {
    fn default() -> Self {
        Self {
            position: Vec2::ZERO,
            zoom: 1.0,
            rotation: 0.0,
            integer_scaling: false,
        }
    }
}

impl Camera2D {
    /// Smallest zoom the camera accepts, in pixels per world unit.
    pub const MIN_ZOOM: f32 = 0.25;
    /// Largest zoom the camera accepts, in pixels per world unit.
    pub const MAX_ZOOM: f32 = 4.0;

    /// Clamps `zoom` into the supported range, mapping `NaN` to `1.0`.
    ///
    /// `f32::clamp` returns `NaN` unchanged, and a `NaN` zoom would poison
    /// every projection and stick forever (a later clamp never recovers it).
    fn sanitize_zoom(zoom: f32) -> f32 {
        if zoom.is_nan() {
            1.0
        } else {
            zoom.clamp(Self::MIN_ZOOM, Self::MAX_ZOOM)
        }
    }

    /// Create a camera centred at `position`.
    pub fn new(position: Vec2, zoom: f32) -> Self {
        Self {
            position,
            zoom: Self::sanitize_zoom(zoom),
            ..Self::default()
        }
    }

    /// World-space point at the centre of the screen (Y-down).
    pub fn position(&self) -> Vec2 {
        self.position
    }

    /// Moves the camera centre.
    pub fn set_position(&mut self, position: Vec2) {
        self.position = position;
    }

    /// Pixels per world unit.
    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    /// Sets the zoom, clamped to [`Camera2D::MIN_ZOOM`]..=[`Camera2D::MAX_ZOOM`].
    pub fn set_zoom(&mut self, zoom: f32) {
        self.zoom = Self::sanitize_zoom(zoom);
    }

    /// View rotation in radians.
    pub fn rotation(&self) -> f32 {
        self.rotation
    }

    /// Sets the view rotation in radians.
    pub fn set_rotation(&mut self, rotation: f32) {
        self.rotation = rotation;
    }

    /// Whether zoom and position are snapped to whole pixels.
    pub fn integer_scaling(&self) -> bool {
        self.integer_scaling
    }

    /// Enables or disables integer pixel snapping.
    pub fn set_integer_scaling(&mut self, enabled: bool) {
        self.integer_scaling = enabled;
    }

    /// Pixels per world unit actually used by the projection.
    ///
    /// [`Camera2D::zoom`] is the raw setting; with integer scaling the
    /// projection rounds it up to whole pixels (at least 1), so screen-space
    /// drawing must divide by this value rather than by the raw zoom.
    pub fn effective_zoom(&self) -> f32 {
        if self.integer_scaling {
            self.zoom.round().max(1.0)
        } else {
            self.zoom.max(1.0e-4)
        }
    }

    /// Camera centre snapped so world coordinates land on whole device pixels
    /// when integer scaling is on.
    ///
    /// One pixel is `1 / zoom` world units. The snap targets the screen centre,
    /// so it also accounts for the half-pixel offset of odd viewport sizes:
    /// `position * zoom - screen / 2` is rounded to an integer, which makes
    /// `world_to_screen` integral for every whole world coordinate.
    pub fn effective_position(&self, screen_width: f32, screen_height: f32) -> Vec2 {
        if self.integer_scaling {
            let zoom = self.effective_zoom();
            let half = Vec2::new(screen_width.max(1.0), screen_height.max(1.0)) * 0.5;
            ((self.position * zoom - half).round() + half) / zoom
        } else {
            self.position
        }
    }

    /// Level-of-detail bucket for the current zoom.
    ///
    /// Thresholds are in pixels per world unit:
    ///
    /// | zoom | LOD | meaning |
    /// |------|-----|---------|
    /// | `>= 0.75` | `0` | full detail |
    /// | `>= 0.35` | `1` | medium detail |
    /// | `< 0.35` | `2` | coarse detail |
    ///
    /// This uses the same effective zoom as [`Camera2D::view_projection`], so
    /// `integer_scaling` (which rounds zoom up to at least 1) always yields
    /// LOD 0. The result is monotonic: zooming out never lowers the LOD.
    pub fn lod(&self) -> u8 {
        let zoom = self.effective_zoom();
        if zoom >= 0.75 {
            0
        } else if zoom >= 0.35 {
            1
        } else {
            MAX_LOD
        }
    }

    /// Compute the view-projection matrix mapping world space to clip space.
    ///
    /// World Y points down; the returned matrix maps the camera centre to
    /// `(0, 0)` in NDC and flips Y so screen pixel `(0, 0)` is the top-left.
    pub fn view_projection(&self, screen_width: f32, screen_height: f32) -> Mat4 {
        let z = self.effective_zoom();
        let c = self.effective_position(screen_width, screen_height);
        let (sin, cos) = self.rotation.sin_cos();
        let a = 2.0 * z / screen_width.max(1.0);
        let b = 2.0 * z / screen_height.max(1.0);

        let m00 = a * cos;
        let m01 = -a * sin;
        let m10 = -b * sin;
        let m11 = -b * cos;
        let tx = -(m00 * c.x + m01 * c.y);
        let ty = -(m10 * c.x + m11 * c.y);

        Mat4::from_cols(
            Vec4::new(m00, m10, 0.0, 0.0),
            Vec4::new(m01, m11, 0.0, 0.0),
            Vec4::new(0.0, 0.0, 1.0, 0.0),
            Vec4::new(tx, ty, 0.0, 1.0),
        )
    }

    /// Convert a window/mouse position (pixels, Y-down, origin top-left) to a
    /// world-space point. Use this for mouse picking.
    pub fn screen_to_world(
        &self,
        screen_x: f32,
        screen_y: f32,
        screen_width: f32,
        screen_height: f32,
    ) -> Vec2 {
        let z = self.effective_zoom();
        let c = self.effective_position(screen_width, screen_height);
        let dx = (screen_x - screen_width * 0.5) / z;
        let dy = (screen_y - screen_height * 0.5) / z;
        let (sin, cos) = self.rotation.sin_cos();
        Vec2::new(c.x + cos * dx + sin * dy, c.y - sin * dx + cos * dy)
    }

    /// Inverse of [`Camera2D::screen_to_world`].
    pub fn world_to_screen(&self, world: Vec2, screen_width: f32, screen_height: f32) -> Vec2 {
        let z = self.effective_zoom();
        let c = self.effective_position(screen_width, screen_height);
        let dx = world.x - c.x;
        let dy = world.y - c.y;
        let (sin, cos) = self.rotation.sin_cos();
        Vec2::new(
            screen_width * 0.5 + (cos * dx - sin * dy) * z,
            screen_height * 0.5 + (sin * dx + cos * dy) * z,
        )
    }

    /// Zoom by `factor` about a screen-space cursor, keeping the world point
    /// under the cursor fixed.
    ///
    /// `factor > 1` zooms in and `factor < 1` zooms out. The resulting zoom is
    /// clamped to [`Camera2D::MIN_ZOOM`]..=[`Camera2D::MAX_ZOOM`]; non-finite or
    /// non-positive factors are ignored. `cursor_screen` and `screen_size` are
    /// in pixels, Y-down, with the origin at the top-left.
    pub fn zoom_at(&mut self, factor: f32, cursor_screen: Vec2, screen_size: Vec2) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let before = self.screen_to_world(
            cursor_screen.x,
            cursor_screen.y,
            screen_size.x,
            screen_size.y,
        );
        let old_zoom = self.effective_zoom();
        self.zoom = Self::sanitize_zoom(self.zoom * factor);
        let new_zoom = self.effective_zoom();
        if new_zoom == old_zoom {
            return;
        }
        // `screen_to_world` is `centre + R(offset) / zoom`, so moving the
        // centre back by the old world offset scaled to the new zoom keeps the
        // point under the cursor fixed.
        let offset = cursor_screen - screen_size * 0.5;
        let (sin, cos) = self.rotation.sin_cos();
        let rotated = Vec2::new(
            cos * offset.x + sin * offset.y,
            -sin * offset.x + cos * offset.y,
        );
        self.position = before - rotated / new_zoom;
        if self.integer_scaling {
            // Snap to the pixel grid. This can move the anchored world point by
            // at most half a pixel, which is the point of pixel-perfect mode.
            self.position = self.effective_position(screen_size.x, screen_size.y);
        }
    }

    /// Ease the camera toward `target` with exponential smoothing.
    ///
    /// Each step covers `1 - exp(-rate * dt)` of the remaining distance, so the
    /// motion is frame-rate independent, strictly monotonic toward the target
    /// and never overshoots. Non-positive or non-finite `dt`/`rate` leave the
    /// camera unchanged.
    pub fn smooth_toward(&mut self, target: Vec2, dt: f32, rate: f32) {
        if dt <= 0.0 || rate <= 0.0 || !dt.is_finite() || !rate.is_finite() {
            return;
        }
        if !target.is_finite() {
            return;
        }
        let alpha = 1.0 - (-rate * dt).exp();
        self.position += (target - self.position) * alpha;
    }

    /// Clamp the camera centre into the world rectangle `[min, max]`.
    pub fn clamp_position(&mut self, min: Vec2, max: Vec2) {
        self.position = self.position.clamp(min, max);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: Vec2, expected: Vec2) {
        assert!(
            (actual - expected).length() < 1.0e-3,
            "{actual:?} != {expected:?}"
        );
    }

    #[test]
    fn zoom_at_keeps_the_world_point_under_the_cursor() {
        let screen = Vec2::new(1280.0, 720.0);
        let cursor = Vec2::new(300.0, 500.0);
        let mut camera = Camera2D::new(Vec2::new(400.0, 250.0), 1.5);
        camera.rotation = 0.4;

        let before = camera.screen_to_world(cursor.x, cursor.y, screen.x, screen.y);
        camera.zoom_at(1.7, cursor, screen);
        assert_close(
            camera.screen_to_world(cursor.x, cursor.y, screen.x, screen.y),
            before,
        );

        camera.zoom_at(1.0 / 1.7, cursor, screen);
        assert_close(
            camera.screen_to_world(cursor.x, cursor.y, screen.x, screen.y),
            before,
        );
    }

    #[test]
    fn zoom_at_clamps_to_the_zoom_range() {
        let screen = Vec2::new(800.0, 600.0);
        let cursor = Vec2::new(200.0, 150.0);
        let mut camera = Camera2D::new(Vec2::ZERO, 1.0);

        camera.zoom_at(100.0, cursor, screen);
        assert_eq!(camera.zoom, Camera2D::MAX_ZOOM);

        camera.zoom_at(1.0e-6, cursor, screen);
        assert_eq!(camera.zoom, Camera2D::MIN_ZOOM);
    }

    #[test]
    fn nan_zoom_is_sanitized() {
        let mut camera = Camera2D::new(Vec2::ZERO, f32::NAN);
        assert_eq!(camera.zoom(), 1.0, "construction must not store NaN");

        camera.set_zoom(f32::NAN);
        assert_eq!(camera.zoom(), 1.0, "set_zoom must not store NaN");

        camera.set_zoom(1.5);
        camera.zoom_at(1.0, Vec2::ZERO, Vec2::new(800.0, 600.0));
        assert_eq!(camera.zoom(), 1.5, "a valid zoom survives a no-op zoom_at");
        assert!(camera.zoom().is_finite());
    }

    #[test]
    fn zoom_at_ignores_invalid_factors() {
        let screen = Vec2::new(800.0, 600.0);
        let mut camera = Camera2D::new(Vec2::ZERO, 1.0);
        camera.zoom_at(0.0, Vec2::ZERO, screen);
        camera.zoom_at(-2.0, Vec2::ZERO, screen);
        camera.zoom_at(f32::NAN, Vec2::ZERO, screen);
        assert_eq!(camera.zoom, 1.0);
        assert_eq!(camera.position, Vec2::ZERO);
    }

    #[test]
    fn smooth_toward_converges_monotonically_without_overshoot() {
        let mut camera = Camera2D::new(Vec2::new(0.0, 100.0), 1.0);
        let target = Vec2::new(100.0, -100.0);
        let mut previous = camera.position;
        for _ in 0..240 {
            camera.smooth_toward(target, 1.0 / 60.0, 8.0);
            assert!(camera.position.x >= previous.x && camera.position.x <= target.x);
            assert!(camera.position.y <= previous.y && camera.position.y >= target.y);
            previous = camera.position;
        }
        assert!((camera.position - target).length() < 0.01);
    }

    #[test]
    fn smooth_toward_needs_positive_time_and_rate() {
        let start = Vec2::new(5.0, 5.0);
        let mut camera = Camera2D::new(start, 1.0);
        camera.smooth_toward(Vec2::new(50.0, 50.0), 0.0, 8.0);
        assert_eq!(camera.position, start);
        camera.smooth_toward(Vec2::new(50.0, 50.0), 1.0 / 60.0, 0.0);
        assert_eq!(camera.position, start);
    }

    #[test]
    fn integer_scaling_snaps_the_camera_to_the_pixel_grid() {
        let mut camera = Camera2D::new(Vec2::new(0.3, 0.7), 3.0);
        camera.set_integer_scaling(true);
        // Odd viewport sizes have a half-pixel centre; the snap must account
        // for it or every sprite lands on a half pixel.
        for (w, h) in [(800.0, 600.0), (801.0, 601.0), (1023.0, 767.0), (1.0, 1.0)] {
            for world in [
                Vec2::new(10.0, 5.0),
                Vec2::new(-4.0, 9.0),
                Vec2::new(0.0, 0.0),
            ] {
                let screen = camera.world_to_screen(world, w, h);
                assert!(
                    (screen.x - screen.x.round()).abs() < 1.0e-3,
                    "x not on the pixel grid at {w}x{h}: {screen:?}"
                );
                assert!(
                    (screen.y - screen.y.round()).abs() < 1.0e-3,
                    "y not on the pixel grid at {w}x{h}: {screen:?}"
                );
            }
        }
    }

    #[test]
    fn clamp_position_stays_inside_the_bounds() {
        let mut camera = Camera2D::new(Vec2::new(-50.0, 500.0), 1.0);
        camera.clamp_position(Vec2::ZERO, Vec2::new(100.0, 100.0));
        assert_eq!(camera.position, Vec2::new(0.0, 100.0));
    }
}
