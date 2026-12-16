//! Immediate-mode, screen-space UI: filled rects, bitmap text and buttons.
//!
//! Everything here is authored in **screen pixels** and converted to world
//! space through the camera (`Camera2D::screen_to_world`), with quad sizes
//! divided by the camera zoom. That keeps the interface fixed on screen while
//! the world pans and zooms underneath it. The conversion assumes the camera has
//! no rotation, which holds because the app never rotates it.

use notmacro_engine::prelude::{Camera2D, DrawCommand, Renderer, Vec2, GLYPH_H, GLYPH_W};

use super::assets::Assets;
use super::render::LAYER_UI;

/// Background/border quads sit below the glyphs.
const LAYER_UI_BG: i32 = LAYER_UI;
const LAYER_UI_TEXT: i32 = LAYER_UI + 1;

/// Screen-space advance of one glyph cell at scale 1.
const GLYPH_ADVANCE: f32 = GLYPH_W as f32;
/// Screen-space height of one glyph cell at scale 1.
const GLYPH_HEIGHT: f32 = GLYPH_H as f32;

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

/// Glyph scale and colour for one text run.
#[derive(Clone, Copy, Debug)]
pub(super) struct TextStyle {
    pub(super) scale: f32,
    pub(super) color: [f32; 4],
}

impl TextStyle {
    pub(super) fn new(scale: f32, color: [f32; 4]) -> Self {
        Self { scale, color }
    }
}

/// Pointer state for immediate-mode widgets.
#[derive(Clone, Copy, Debug)]
pub(super) struct Pointer {
    pub(super) pos: Vec2,
    pub(super) clicked: bool,
}

/// Screen width of `content` at the given glyph scale.
pub(super) fn text_width(content: &str, scale: f32) -> f32 {
    content.chars().count() as f32 * GLYPH_ADVANCE * scale
}

/// Effective pixels-per-world-unit used by the camera projection.
///
/// [`Camera2D::zoom`] is the raw setting; with integer scaling the projection
/// rounds it up to at least 1. Screen-space drawing must divide by the same
/// value, otherwise the UI is drawn too small.
pub(super) fn effective_zoom(camera: &Camera2D) -> f32 {
    if camera.integer_scaling() {
        camera.zoom().round().max(1.0)
    } else {
        camera.zoom().max(1e-4)
    }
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
    let zoom = effective_zoom(camera);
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
pub(super) fn text(
    renderer: &mut Renderer,
    assets: &Assets,
    camera: &Camera2D,
    viewport: Vec2,
    pos: Vec2,
    style: TextStyle,
    content: &str,
) {
    let atlas = assets.atlas_handle();
    let zoom = effective_zoom(camera);
    let advance = GLYPH_ADVANCE * style.scale;
    let glyph_h = GLYPH_HEIGHT * style.scale;
    let mut cursor = pos.x;

    for ch in content.chars() {
        if let Some(uv) = assets.glyph(ch.to_ascii_uppercase()) {
            let world = camera.screen_to_world(
                cursor + advance * 0.5,
                pos.y + glyph_h * 0.5,
                viewport.x,
                viewport.y,
            );
            renderer.submit(DrawCommand::Sprite {
                texture: atlas,
                x: world.x,
                y: world.y,
                w: advance / zoom,
                h: glyph_h / zoom,
                rotation: 0.0,
                color: style.color,
                uv: uv.as_array(),
                layer: LAYER_UI_TEXT,
            });
        }
        cursor += advance;
    }
}

/// Immediate-mode button: draws a hover/active rect plus a centred label and
/// reports whether it was clicked this frame.
pub(super) fn button(
    assets: &Assets,
    renderer: &mut Renderer,
    camera: &Camera2D,
    viewport: Vec2,
    label: &str,
    rect: Rect,
    pointer: Pointer,
) -> bool {
    let hover = rect.contains(pointer.pos);
    let active = hover && pointer.clicked;
    let fill_color = if active {
        [0.30, 0.42, 0.58, 0.98]
    } else if hover {
        [0.20, 0.30, 0.42, 0.98]
    } else {
        [0.12, 0.17, 0.24, 0.96]
    };
    fill(renderer, camera, viewport.x, viewport.y, rect, fill_color);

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
        fill(renderer, camera, viewport.x, viewport.y, edge, border);
    }

    let style = TextStyle::new(2.0, [0.95, 0.97, 1.0, 1.0]);
    let tx = rect.x + (rect.w - text_width(label, style.scale)) * 0.5;
    let ty = rect.y + (rect.h - GLYPH_HEIGHT * style.scale) * 0.5;
    text(
        renderer,
        assets,
        camera,
        viewport,
        Vec2::new(tx, ty),
        style,
        label,
    );

    hover && pointer.clicked
}

#[cfg(test)]
mod tests {
    use notmacro_engine::prelude::{Camera2D, Vec2};

    use super::effective_zoom;

    #[test]
    fn effective_zoom_matches_the_projection() {
        let mut camera = Camera2D::new(Vec2::ZERO, 2.4);
        assert!((effective_zoom(&camera) - 2.4).abs() < 1e-6);
        camera.set_integer_scaling(true);
        assert_eq!(effective_zoom(&camera), 2.0);
        camera.set_zoom(0.25);
        // Integer scaling never goes below 1 px per world unit.
        assert_eq!(effective_zoom(&camera), 1.0);
    }
}
