//! Orthographic 2D camera and its screen/world math.

use glam::{Mat4, Vec2, Vec4};

/// Highest level-of-detail bucket returned by [`Camera2D::lod`].
///
/// LOD buckets run `0..=MAX_LOD`, from full detail to the coarsest view.
pub const MAX_LOD: u8 = 2;

/// Orthographic 2D camera with optional integer pixel snapping.
#[derive(Clone, Copy, Debug)]
pub struct Camera2D {
    /// World-space point at the centre of the screen (Y-down).
    pub position: Vec2,
    /// Pixels per world unit. Larger = zoomed in.
    pub zoom: f32,
    /// View rotation in radians (counter-clockwise in world space).
    pub rotation: f32,
    /// Round zoom and camera position to whole units for crisp pixel art.
    pub integer_scaling: bool,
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
    /// Create a camera centred at `position`.
    pub fn new(position: Vec2, zoom: f32) -> Self {
        Self {
            position,
            zoom,
            ..Self::default()
        }
    }

    fn effective_zoom(&self) -> f32 {
        if self.integer_scaling {
            self.zoom.round().max(1.0)
        } else {
            self.zoom.max(1.0e-4)
        }
    }

    fn effective_position(&self) -> Vec2 {
        if self.integer_scaling {
            self.position.round()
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
        let c = self.effective_position();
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
        let c = self.effective_position();
        let dx = (screen_x - screen_width * 0.5) / z;
        let dy = (screen_y - screen_height * 0.5) / z;
        let (sin, cos) = self.rotation.sin_cos();
        Vec2::new(c.x + cos * dx + sin * dy, c.y - sin * dx + cos * dy)
    }

    /// Inverse of [`Camera2D::screen_to_world`].
    pub fn world_to_screen(&self, world: Vec2, screen_width: f32, screen_height: f32) -> Vec2 {
        let z = self.effective_zoom();
        let c = self.effective_position();
        let dx = world.x - c.x;
        let dy = world.y - c.y;
        let (sin, cos) = self.rotation.sin_cos();
        Vec2::new(
            screen_width * 0.5 + (cos * dx - sin * dy) * z,
            screen_height * 0.5 + (sin * dx + cos * dy) * z,
        )
    }
}
