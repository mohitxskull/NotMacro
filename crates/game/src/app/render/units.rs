//! Unit readability rules and the unlit unit overlay.
//!
//! The world pass draws a unit body only while it is large enough to read. The
//! overlay pass, submitted after lighting, always draws one bright team marker
//! and, for selected units, a square outline at every LOD. Nothing here touches
//! simulation state.

use notmacro_engine::prelude::{Camera2D, DrawCommand, Renderer, Texture2D};
use notmacro_game::world::{Game, SpriteView, UnitKind};

use super::super::presentation::Presentation;
use super::super::TILE;
use super::{team_color, team_marker_color, LAYER_OVERLAY};

/// Minimum on-screen footprint of a unit, in screen pixels.
pub(super) const MIN_UNIT_PIXELS: f32 = 8.0;
/// Outline half-extent as a fraction of the unit footprint.
const OUTLINE_EXTENT: f32 = 0.62;
/// Minimum outline thickness in screen pixels.
const OUTLINE_PIXELS: f32 = 1.5;
/// Minimum team-marker size in screen pixels.
const MARKER_PIXELS: f32 = 5.0;
/// Infantry markers are diamonds; tanks stay square.
const INFANTRY_MARKER_ROTATION: f32 = std::f32::consts::FRAC_PI_4;

/// Square footprint of a unit sprite, in world pixels.
pub(super) fn unit_size(kind: UnitKind) -> f32 {
    match kind {
        UnitKind::Infantry => 20.0,
        UnitKind::Tank => 28.0,
    }
}

/// How a unit is represented at one LOD.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UnitDetail {
    /// Textured sprite body in the world pass.
    Sprite,
    /// One simple strategic icon in the overlay pass.
    Icon,
}

/// Resolved size and representation of a unit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct UnitVisual {
    pub(super) size: f32,
    pub(super) detail: UnitDetail,
}

/// Chooses the representation for `kind` at `lod` and `zoom`.
///
/// The size never drops below [`MIN_UNIT_PIXELS`] on screen, and the coarsest
/// LOD switches to the strategic icon instead of shrinking the sprite to a few
/// pixels.
pub(super) fn unit_visual(kind: UnitKind, lod: u8, zoom: f32) -> UnitVisual {
    let zoom = zoom.max(1.0e-4);
    UnitVisual {
        size: unit_size(kind).max(MIN_UNIT_PIXELS / zoom),
        detail: if lod >= 2 {
            UnitDetail::Icon
        } else {
            UnitDetail::Sprite
        },
    }
}

fn centre(sprite: SpriteView, bob: f32) -> (f32, f32) {
    (
        sprite.x * TILE + TILE * 0.5,
        sprite.y * TILE + TILE * 0.5 + bob,
    )
}

/// World-pass body command for one unit, or `None` when the strategic icon
/// replaces it at the coarsest LOD.
pub(super) fn unit_world_command(
    sprite: SpriteView,
    lod: u8,
    zoom: f32,
    bob: f32,
    texture: Texture2D,
    uv: [f32; 4],
    layer: i32,
) -> Option<DrawCommand> {
    let visual = unit_visual(sprite.kind, lod, zoom);
    if visual.detail == UnitDetail::Icon {
        return None;
    }
    let (x, y) = centre(sprite, bob);
    Some(DrawCommand::Sprite {
        texture,
        x,
        y,
        w: visual.size,
        h: visual.size,
        rotation: 0.0,
        color: team_color(sprite.team),
        uv,
        layer,
    })
}

/// Emits the unlit overlay commands for one unit.
///
/// Always one team marker (the strategic icon at the coarsest LOD) and, when
/// selected, a four-line outline. `pulse` only modulates outline alpha.
pub(super) fn emit_unit_overlay<F: FnMut(DrawCommand)>(
    mut emit: F,
    sprite: SpriteView,
    lod: u8,
    zoom: f32,
    bob: f32,
    pulse: f32,
) {
    let zoom = zoom.max(1.0e-4);
    let visual = unit_visual(sprite.kind, lod, zoom);
    let (x, y) = centre(sprite, bob);
    let rotation = match sprite.kind {
        UnitKind::Infantry => INFANTRY_MARKER_ROTATION,
        UnitKind::Tank => 0.0,
    };

    match visual.detail {
        UnitDetail::Icon => {
            // Strategic icon: one solid team-coloured shape standing in for
            // the sub-pixel sprite.
            let size = (MARKER_PIXELS / zoom).max(visual.size * 0.5);
            emit(DrawCommand::Rect {
                x,
                y,
                w: size,
                h: size,
                rotation,
                color: team_marker_color(sprite.team),
                layer: LAYER_OVERLAY,
            });
        }
        UnitDetail::Sprite => {
            // Team marker above the body, always at least a few pixels wide.
            let size = (MARKER_PIXELS / zoom).max(visual.size * 0.24);
            emit(DrawCommand::Rect {
                x,
                y: y - visual.size * 0.5 - size * 0.5,
                w: size,
                h: size,
                rotation,
                color: team_marker_color(sprite.team),
                layer: LAYER_OVERLAY,
            });
        }
    }

    if sprite.selected {
        let alpha = 0.75 + 0.25 * pulse.clamp(0.0, 1.0);
        push_selection_outline(&mut emit, x, y, visual.size, zoom, alpha);
    }
}

/// Draws the unlit unit overlay for every visible unit.
///
/// Call this after the world has been resolved through lighting and post, so
/// selection and team cues are never darkened.
pub(crate) fn draw_unit_overlays(
    game: &Game,
    renderer: &mut Renderer,
    camera: &Camera2D,
    presentation: &Presentation,
) {
    let alpha = game.interpolation_alpha();
    let lod = camera.lod();
    let zoom = camera.effective_zoom();
    let bob = presentation.bob_offset();
    let pulse = presentation.selection_strength();
    game.for_each_visible_sprite_interpolated(alpha, |sprite| {
        emit_unit_overlay(
            |command| renderer.submit(command),
            sprite,
            lod,
            zoom,
            bob,
            pulse,
        );
    });
}

/// Four-line square outline around a unit. Never LOD-gated: it is the
/// selection cue that must survive the coarsest zoom.
fn push_selection_outline<F: FnMut(DrawCommand)>(
    emit: &mut F,
    x: f32,
    y: f32,
    size: f32,
    zoom: f32,
    alpha: f32,
) {
    let half = size * OUTLINE_EXTENT;
    let thickness = (OUTLINE_PIXELS / zoom).max(1.0);
    let color = [0.78, 1.0, 0.86, alpha];
    let edges = [
        (x - half, y - half, x + half, y - half),
        (x + half, y - half, x + half, y + half),
        (x + half, y + half, x - half, y + half),
        (x - half, y + half, x - half, y - half),
    ];
    for (x1, y1, x2, y2) in edges {
        emit(DrawCommand::Line {
            x1,
            y1,
            x2,
            y2,
            thickness,
            color,
            layer: LAYER_OVERLAY,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::LAYER_DEPTH;
    use super::*;

    fn sprite(kind: UnitKind, selected: bool) -> SpriteView {
        SpriteView {
            x: 4.0,
            y: 6.0,
            kind,
            team: 0,
            health: 1.0,
            selected,
            id: 1,
        }
    }

    #[test]
    fn fine_lod_keeps_the_sprite_and_coarse_lod_uses_the_icon() {
        assert_eq!(
            unit_visual(UnitKind::Infantry, 0, 1.0).detail,
            UnitDetail::Sprite
        );
        assert_eq!(
            unit_visual(UnitKind::Infantry, 1, 1.0).detail,
            UnitDetail::Sprite
        );
        assert_eq!(
            unit_visual(UnitKind::Infantry, 2, 0.25).detail,
            UnitDetail::Icon
        );
    }

    #[test]
    fn minimum_on_screen_size_is_enforced_at_every_lod() {
        for kind in [UnitKind::Infantry, UnitKind::Tank] {
            for lod in 0..=2 {
                let zoom = 0.25;
                let visual = unit_visual(kind, lod, zoom);
                assert!(
                    visual.size * zoom >= MIN_UNIT_PIXELS - 1.0e-4,
                    "{kind:?} at LOD {lod} is only {} px",
                    visual.size * zoom
                );
            }
        }
    }

    #[test]
    fn selection_outline_is_drawn_at_every_lod() {
        for lod in 0..=2 {
            let mut lines = 0;
            emit_unit_overlay(
                |command| {
                    if matches!(command, DrawCommand::Line { .. }) {
                        lines += 1;
                    }
                },
                sprite(UnitKind::Infantry, true),
                lod,
                0.25,
                0.0,
                0.5,
            );
            assert_eq!(lines, 4, "LOD {lod} lost the selection outline");
        }
    }

    #[test]
    fn overlay_commands_are_tagged_for_the_unlit_pass() {
        for lod in 0..=2 {
            let mut layers = Vec::new();
            emit_unit_overlay(
                |command| layers.push(command.layer()),
                sprite(UnitKind::Tank, true),
                lod,
                0.25,
                0.0,
                1.0,
            );
            assert!(!layers.is_empty());
            assert!(
                layers.iter().all(|layer| *layer == LAYER_OVERLAY),
                "LOD {lod} leaked an overlay command into another pass: {layers:?}"
            );
        }
    }

    #[test]
    fn lit_world_commands_stay_below_the_overlay_layer() {
        for lod in 0..=2 {
            if let Some(command) = unit_world_command(
                sprite(UnitKind::Infantry, true),
                lod,
                1.0,
                0.0,
                Texture2D::default(),
                [0.0; 4],
                LAYER_DEPTH,
            ) {
                assert!(
                    command.layer() < LAYER_OVERLAY,
                    "LOD {lod} submitted an overlay command in the lit pass"
                );
            }
        }
    }

    #[test]
    fn selection_draw_counts_before_and_after() {
        // Before: one soft glow circle per selected unit, only while
        // `visible_at_lod(lod, 1)` held (so nothing at the coarsest LOD).
        let before = |selected: usize, lod: u8| {
            if DrawCommand::visible_at_lod(lod, 1) {
                selected
            } else {
                0
            }
        };
        // After: one marker plus four outline lines per selected unit at
        // every LOD.
        for selected in [0usize, 100, 1500] {
            for lod in 0..=2 {
                let mut after = 0;
                for _ in 0..selected {
                    emit_unit_overlay(
                        |_| after += 1,
                        sprite(UnitKind::Infantry, true),
                        lod,
                        0.25,
                        0.0,
                        0.0,
                    );
                }
                assert_eq!(after, selected * 5);
                if lod == 0 {
                    assert_eq!(before(selected, lod), selected);
                }
                if lod == 2 {
                    assert_eq!(before(selected, lod), 0);
                }
            }
        }
    }
}
