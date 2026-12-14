//! Immediate-mode, screen-space UI: filled rects, bitmap text and buttons.
//!
//! Everything here is authored in **screen pixels** and converted to world
//! space through the camera (`Camera2D::screen_to_world`), with quad sizes
//! divided by the camera zoom. That keeps the interface fixed on screen while
//! the world pans and zooms underneath it. The conversion assumes the camera has
//! no rotation, which holds because the app never rotates it.

use notmacro_engine::glam::Vec2;
use notmacro_engine::renderer::{Camera2D, DrawCommand, Renderer};

use super::assets::Assets;
use super::render::LAYER_UI;

/// Background/border quads sit below the glyphs.
const LAYER_UI_BG: i32 = LAYER_UI;
const LAYER_UI_TEXT: i32 = LAYER_UI + 1;

/// An axis-aligned rectangle in screen pixels (origin top-left).
#[derive(Clone, Copy, Debug)]
pub(super) struct Rect {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) w: f32,
    pub(super) h: f32,
}

impl Rect {
    pub(super) fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// Whether a screen-space point lies inside this rectangle.
    pub(super) fn contains(self, p: Vec2) -> bool {
        p.x >= self.x && p.x <= self.x + self.w && p.y >= self.y && p.y <= self.y + self.h
    }
}

/// Screen width of `content` at the given glyph scale (6 px advance per char).
pub(super) fn text_width(content: &str, scale: f32) -> f32 {
    content.chars().count() as f32 * 6.0 * scale
}

/// Fills a screen-space rectangle with a solid colour.
pub(super) fn fill(
    renderer: &mut Renderer,
    camera: &Camera2D,
    w: f32,
    h: f32,
    rect: Rect,
    color: [f32; 4],
) {
    let zoom = camera.zoom.max(1e-4);
    let center = camera.screen_to_world(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5, w, h);
    renderer.submit(DrawCommand::Rect {
        x: center.x,
        y: center.y,
        w: rect.w / zoom,
        h: rect.h / zoom,
        rotation: 0.0,
        color,
        layer: LAYER_UI_BG,
    });
}

/// Draws a string as screen-fixed bitmap-font quads.
///
/// Each glyph's screen position is converted to world space through the camera,
/// and its world size is divided by the zoom, so the text keeps a constant
/// on-screen size while the world pans and zooms underneath it.
#[allow(clippy::too_many_arguments)]
pub(super) fn text(
    renderer: &mut Renderer,
    assets: &Assets,
    camera: &Camera2D,
    w: f32,
    h: f32,
    x: f32,
    y: f32,
    scale: f32,
    content: &str,
    color: [f32; 4],
) {
    let atlas = assets.atlas_handle();
    let zoom = camera.zoom.max(1e-4);
    let advance = 6.0 * scale; // glyph cell width in screen pixels
    let glyph_h = 8.0 * scale;
    let mut cursor = x;

    for ch in content.chars() {
        if let Some(uv) = assets.glyph(ch.to_ascii_uppercase()) {
            let world = camera.screen_to_world(cursor + advance * 0.5, y + glyph_h * 0.5, w, h);
            renderer.submit(DrawCommand::Sprite {
                texture: atlas,
                x: world.x,
                y: world.y,
                w: advance / zoom,
                h: glyph_h / zoom,
                rotation: 0.0,
                color,
                uv: uv.as_array(),
                layer: LAYER_UI_TEXT,
            });
        }
        cursor += advance;
    }
}

/// Immediate-mode button: draws a hover/active rect plus a centred label and
/// reports whether it was clicked this frame.
#[allow(clippy::too_many_arguments)]
pub(super) fn button(
    assets: &Assets,
    renderer: &mut Renderer,
    camera: &Camera2D,
    w: f32,
    h: f32,
    label: &str,
    rect: Rect,
    mouse: Vec2,
    clicked: bool,
) -> bool {
    let hover = rect.contains(mouse);
    let active = hover && clicked;
    let fill_color = if active {
        [0.30, 0.42, 0.58, 0.98]
    } else if hover {
        [0.20, 0.30, 0.42, 0.98]
    } else {
        [0.12, 0.17, 0.24, 0.96]
    };
    fill(renderer, camera, w, h, rect, fill_color);

    // 2 px border, brighter while hovered.
    let border = if hover {
        [0.55, 0.75, 1.0, 1.0]
    } else {
        [0.30, 0.38, 0.50, 1.0]
    };
    let t = 2.0;
    for edge in [
        Rect::new(rect.x, rect.y, rect.w, t),
        Rect::new(rect.x, rect.y + rect.h - t, rect.w, t),
        Rect::new(rect.x, rect.y, t, rect.h),
        Rect::new(rect.x + rect.w - t, rect.y, t, rect.h),
    ] {
        fill(renderer, camera, w, h, edge, border);
    }

    let scale = 2.0;
    let tx = rect.x + (rect.w - text_width(label, scale)) * 0.5;
    let ty = rect.y + (rect.h - 8.0 * scale) * 0.5;
    text(
        renderer,
        assets,
        camera,
        w,
        h,
        tx,
        ty,
        scale,
        label,
        [0.95, 0.97, 1.0, 1.0],
    );

    hover && clicked
}
