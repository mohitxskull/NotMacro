//! Selection state and rectangle selection.

use notmacro_engine::prelude::{EntityHandle as Entity, Position};

use super::events::GameEvent;
use super::units::PLAYER_TEAM;
use super::{Game, Selected, Team, UnitKind};

impl Game {
    /// Selects player units inside an inclusive world-space rectangle.
    ///
    /// A zero-size rectangle (single click) gets a one-tile tolerance so it is
    /// usable without pixel-perfect coordinates. Returns the number selected
    /// and emits a [`GameEvent::Select`] when non-zero.
    pub fn select_in_rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32) -> usize {
        let (min_x, max_x) = (x0.min(x1), x0.max(x1));
        let (min_y, max_y) = (y0.min(y1), y0.max(y1));
        let pad = i32::from(min_x == max_x && min_y == max_y);
        // A command can carry any i32: saturate instead of overflowing when a
        // click rectangle sits at an extreme.
        let (lo_x, hi_x) = (min_x.saturating_sub(pad), max_x.saturating_add(pad));
        let (lo_y, hi_y) = (min_y.saturating_sub(pad), max_y.saturating_add(pad));

        let mut candidates: Vec<(Entity, Position)> = Vec::new();
        self.ecs
            .for_each_ordered::<(&Position, &Team, &UnitKind), _>(|entity, (pos, team, _)| {
                if team.0 == PLAYER_TEAM {
                    candidates.push((entity, *pos));
                }
            });

        let mut count = 0usize;
        for (entity, pos) in candidates {
            let inside = pos.x >= lo_x && pos.x <= hi_x && pos.y >= lo_y && pos.y <= hi_y;
            if let Ok(mut selected) = self.ecs.get_mut::<Selected>(entity) {
                selected.0 = inside;
            }
            if inside {
                count += 1;
            }
        }
        if count > 0 {
            self.events.push(GameEvent::Select {
                x: (min_x as f32 + max_x as f32) * 0.5,
                y: (min_y as f32 + max_y as f32) * 0.5,
            });
        }
        count
    }
}
