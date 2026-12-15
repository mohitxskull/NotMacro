//! Presentation-only interpolation between fixed simulation ticks.
//!
//! The view cache keeps the previous tick's keyed views; this module matches
//! them to the current ones and lerps the positions. Nothing here writes back
//! into the ECS, the RNG or any hashed state, so the simulation is bit-for-bit
//! identical whatever interpolation fraction is used.

use super::{BuildingView, ProjectileView, SpriteView};

/// A view paired with the ECS entity key it was produced from.
///
/// The key identifies one entity across ticks, so the previous tick's entry can
/// be matched to the current one with a merge walk over two sorted lists.
#[derive(Clone, Copy)]
pub(super) struct Keyed<T> {
    pub(super) key: u64,
    pub(super) view: T,
}

/// Current and previous tick's keyed views for one kind of entity.
///
/// Both lists are sorted by entity key. The previous list is only kept when it
/// is exactly one tick behind, which is what makes interpolation meaningful.
pub(super) struct ViewLists<T> {
    pub(super) current: Vec<Keyed<T>>,
    pub(super) previous: Vec<Keyed<T>>,
}

impl<T> Default for ViewLists<T> {
    fn default() -> Self {
        Self {
            current: Vec::new(),
            previous: Vec::new(),
        }
    }
}

impl<T: Copy> ViewLists<T> {
    /// Rotate the current list into `previous` and prepare a fresh build.
    ///
    /// When more than one tick elapsed (or this is the first build) the old
    /// list is not one tick behind, so it is dropped and interpolation falls
    /// back to the current view for this frame.
    pub(super) fn begin_tick(&mut self, one_tick: bool) {
        std::mem::swap(&mut self.previous, &mut self.current);
        self.current.clear();
        if !one_tick {
            self.previous.clear();
        }
    }

    /// Call `f` once per current entry, lerping matching previous entries.
    ///
    /// `alpha` is the interpolation fraction between ticks; `0` yields the
    /// previous tick's position and `1` the current one. Entries without a
    /// previous match (spawns) are drawn at their current position.
    pub(super) fn for_each<F, L>(&self, alpha: f32, lerp: L, mut f: F)
    where
        F: FnMut(T),
        L: Fn(T, T, f32) -> T,
    {
        // `partial_cmp` treats NaN as "not interpolating", which falls back to
        // the current view instead of producing NaN positions.
        let interpolating = matches!(alpha.partial_cmp(&1.0), Some(std::cmp::Ordering::Less));
        if !interpolating || self.previous.is_empty() {
            for entry in &self.current {
                f(entry.view);
            }
            return;
        }
        let alpha = alpha.max(0.0);
        let mut previous = self.previous.iter().peekable();
        for current in &self.current {
            while let Some(entry) = previous.peek() {
                if entry.key < current.key {
                    previous.next();
                } else {
                    break;
                }
            }
            let view = match previous.peek() {
                Some(entry) if entry.key == current.key => lerp(entry.view, current.view, alpha),
                _ => current.view,
            };
            f(view);
        }
    }
}

/// Linear blend of one position component.
///
/// The endpoints are returned exactly, so `alpha = 1` reproduces the current
/// view bit for bit.
fn lerp(previous: f32, current: f32, alpha: f32) -> f32 {
    if alpha <= 0.0 {
        previous
    } else if alpha >= 1.0 {
        current
    } else {
        previous + (current - previous) * alpha
    }
}

pub(super) fn lerp_sprite(previous: SpriteView, current: SpriteView, alpha: f32) -> SpriteView {
    SpriteView {
        x: lerp(previous.x, current.x, alpha),
        y: lerp(previous.y, current.y, alpha),
        ..current
    }
}

pub(super) fn lerp_building(
    previous: BuildingView,
    current: BuildingView,
    alpha: f32,
) -> BuildingView {
    BuildingView {
        x: lerp(previous.x, current.x, alpha),
        y: lerp(previous.y, current.y, alpha),
        ..current
    }
}

pub(super) fn lerp_projectile(
    previous: ProjectileView,
    current: ProjectileView,
    alpha: f32,
) -> ProjectileView {
    ProjectileView {
        x: lerp(previous.x, current.x, alpha),
        y: lerp(previous.y, current.y, alpha),
        ..current
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::UnitKind;

    fn fake_sprite(x: f32) -> SpriteView {
        SpriteView {
            x,
            y: 0.0,
            kind: UnitKind::Infantry,
            team: 0,
            health: 1.0,
            selected: false,
            id: 0,
        }
    }

    #[test]
    fn interpolation_lerps_matching_entities_and_keeps_new_ones() {
        let lists = ViewLists {
            previous: vec![
                Keyed {
                    key: 1,
                    view: fake_sprite(0.0),
                },
                Keyed {
                    key: 2,
                    view: fake_sprite(10.0),
                },
            ],
            current: vec![
                Keyed {
                    key: 2,
                    view: fake_sprite(20.0),
                },
                Keyed {
                    key: 3,
                    view: fake_sprite(30.0),
                },
            ],
        };

        let mut xs = Vec::new();
        lists.for_each(0.25, lerp_sprite, |sprite| xs.push(sprite.x));
        // Key 2 is lerped, key 3 has no history and is drawn at its current
        // position, key 1 disappeared and is not drawn.
        assert_eq!(xs, vec![12.5, 30.0]);

        let mut current = Vec::new();
        lists.for_each(1.0, lerp_sprite, |sprite| current.push(sprite.x));
        assert_eq!(
            current,
            vec![20.0, 30.0],
            "alpha 1 is exactly the current view"
        );
    }

    #[test]
    fn alpha_zero_is_the_previous_tick() {
        let lists = ViewLists {
            previous: vec![Keyed {
                key: 7,
                view: fake_sprite(4.0),
            }],
            current: vec![Keyed {
                key: 7,
                view: fake_sprite(8.0),
            }],
        };
        let mut xs = Vec::new();
        lists.for_each(0.0, lerp_sprite, |sprite| xs.push(sprite.x));
        assert_eq!(xs, vec![4.0]);
    }
}
