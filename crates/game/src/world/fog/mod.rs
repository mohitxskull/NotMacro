//! Visibility and explored grids with shadowcast line of sight.
//!
//! Visibility is maintained **incrementally** with a per-tile refcount instead
//! of clearing and stamping the whole map every tick:
//!
//! * [`Scratch::fog_eyes_prev`](super::scratch::Scratch) remembers the stamped
//!   position of every player unit from the previous tick (and `fog_eyes_next`
//!   the current one).
//! * Each tick the eye map is diffed against the ECS. Only units that moved,
//!   spawned or despawned have their old visible set removed and their new one
//!   added.
//! * [`Scratch::fog_counts`](super::scratch::Scratch) counts how many eyes see
//!   a tile, so overlapping eyes stay visible until the last one leaves.
//!   `visible[i]` is exactly `counts[i] > 0` at all times.
//! * `explored` is sticky: it is only ever set, never cleared.
//!
//! A tile is visible only when the straight line from the eye to it is not
//! blocked earlier by an occluder ([`Game::blocks_sight`]): opaque terrain
//! (forest canopies) or a building footprint. Sight is computed with symmetric
//! shadowcasting (see [`los::cast_light`]) using exact integer slopes, so the
//! result is deterministic, does not depend on floating point, and two open
//! tiles see each other or neither does.
//!
//! When the set of building occluders changes (a building is built or
//! destroyed) every eye's line of sight may have changed, so the incremental
//! state is discarded and [`Game::rebuild_fog`] recomputes it. That is also the
//! full-recompute fallback used at construction and after loading a save.

mod cache;
mod incremental;
mod los;
mod visibility;

#[cfg(test)]
mod tests;

pub(super) use visibility::VISION;
