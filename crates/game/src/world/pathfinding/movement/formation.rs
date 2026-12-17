//! Formation slots for group travel orders.
//!
//! A travel order keeps one shared destination (the region centre) so every
//! unit follows one flow field. Slots spread the group over distinct free
//! tiles near that centre: with a single success tile the first arrival owned
//! it forever and every other unit waited.

use notmacro_engine::prelude::{Ecs, EntityHandle as Entity, Position};

use crate::world::map::{MAP_H, MAP_W};
use crate::world::placement::Placement;
use crate::world::{MoveGoal, StableId};

/// Extra tiles searched beyond a slot's own offset when deciding the region.
pub(super) const REGION_MARGIN: i32 = 3;

/// One unit that will receive a travel order: identity, handle, position.
pub(super) type UnitOrigin = (StableId, Entity, Position);

/// Chebyshev (ring) distance between a tile and a centre.
pub(super) fn chebyshev(tile: Position, centre: (i32, i32)) -> i32 {
    (tile.x - centre.0).abs().max((tile.y - centre.1).abs())
}

/// Radius (Chebyshev, around the region centre) at which a unit stops
/// following the shared flow field and steers to its own slot.
///
/// Derived from the slot set: a unit switches once it is within its own slot's
/// offset from the centre plus [`REGION_MARGIN`]. A unit without a slot has
/// radius `0`, so it follows the field exactly to the centre (the old
/// behaviour, kept for the AI's plain `MoveTo`).
pub(super) fn region_radius(slot: Option<Position>, centre: (i32, i32)) -> i32 {
    match slot {
        Some(slot) => chebyshev(slot, centre).saturating_add(REGION_MARGIN),
        None => 0,
    }
}

/// Collects up to `count` distinct free tiles around `origin` into `out`.
///
/// Same deterministic ring order as `Placement::free_tile_near`: radius
/// `0, 1, 2, ...`; within a ring `dy = -r..=r` then `dx = -r..=r`, keeping only
/// the ring border, so ties resolve row-major. Occupied tiles (units and
/// buildings) are skipped, which also makes the result distinct by
/// construction. Stops early when `count` are found or the map is exhausted.
pub(super) fn collect_slots(
    placement: &Placement,
    origin: Position,
    count: usize,
    out: &mut Vec<Position>,
) {
    out.clear();
    if count == 0 {
        return;
    }
    let origin = Position::new(origin.x.clamp(0, MAP_W - 1), origin.y.clamp(0, MAP_H - 1));
    for radius in 0..=MAP_W.max(MAP_H) {
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                if dx.abs().max(dy.abs()) != radius {
                    continue;
                }
                let x = origin.x + dx;
                let y = origin.y + dy;
                if placement.is_free_for_unit(x, y) {
                    out.push(Position::new(x, y));
                    if out.len() == count {
                        return;
                    }
                }
            }
        }
    }
}

/// Assigns each unit the nearest unused slot, ties by slot discovery index.
///
/// Units are already sorted by [`StableId`] by the caller, so the result is
/// independent of ECS iteration order. Keeping each unit close to its own
/// origin keeps paths from crossing.
pub(super) fn assign_slots(units: &[UnitOrigin], slots: &[Position]) -> Vec<Option<usize>> {
    let mut used = vec![false; slots.len()];
    let mut assignment = Vec::with_capacity(units.len());
    for (_, _, pos) in units {
        let mut best: Option<(i64, usize)> = None;
        for (index, slot) in slots.iter().enumerate() {
            if used[index] {
                continue;
            }
            let distance = pos.distance_squared(*slot);
            let key = (distance, index);
            if best.is_none_or(|current| key < current) {
                best = Some(key);
            }
        }
        match best {
            Some((_, index)) => {
                used[index] = true;
                assignment.push(Some(index));
            }
            None => assignment.push(None),
        }
    }
    assignment
}

/// The unit's goal, or the default when it has none.
pub(super) fn goal_of(ecs: &Ecs, entity: Entity) -> MoveGoal {
    ecs.get::<MoveGoal>(entity)
        .map_or(MoveGoal::default(), |goal| *goal)
}

/// Resets a unit's goal to "no slot, no retries".
pub(super) fn clear_goal(ecs: &mut Ecs, entity: Entity) {
    if let Ok(mut goal) = ecs.get_mut::<MoveGoal>(entity) {
        if *goal != MoveGoal::default() {
            *goal = MoveGoal::default();
        }
    }
}

/// Nearest free tile to the unit itself that no other unit targets as a goal.
///
/// The search starts at the unit, not at the centre: a congested formation
/// locks units into a ring where every strictly-closer neighbour is occupied,
/// so a slot picked near the centre can be unreachable behind the ring. A tile
/// just outside the ring is adjacent and reachable instead. Only tiles inside
/// the region (the unit's region radius plus one margin around the centre) are
/// considered, in the same row-major ring order as [`collect_slots`]. The
/// unit's current slot is skipped: it is exactly the one it cannot reach.
/// Returns `None` when the region is full, in which case the caller leaves the
/// unit waiting with its blocked counter.
pub(super) fn reassign_slot(
    ecs: &Ecs,
    placement: &Placement,
    centre: (i32, i32),
    unit: Entity,
    pos: Position,
    goal: MoveGoal,
) -> Option<Position> {
    let origin = Position::new(pos.x.clamp(0, MAP_W - 1), pos.y.clamp(0, MAP_H - 1));
    let limit = region_radius(goal.slot, centre).saturating_add(REGION_MARGIN);
    // Beyond this ring every tile is outside the region by the triangle
    // inequality, so the scan is complete.
    let max_radius = limit.saturating_add(chebyshev(origin, centre));
    for radius in 0..=max_radius {
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                if dx.abs().max(dy.abs()) != radius {
                    continue;
                }
                let x = origin.x + dx;
                let y = origin.y + dy;
                let candidate = Position::new(x, y);
                if chebyshev(candidate, centre) > limit || goal.slot == Some(candidate) {
                    continue;
                }
                if !placement.is_free_for_unit(x, y) || claimed_by_other(ecs, unit, x, y) {
                    continue;
                }
                return Some(candidate);
            }
        }
    }
    None
}

/// Whether another unit already targets `(x, y)` as its formation slot.
fn claimed_by_other(ecs: &Ecs, unit: Entity, x: i32, y: i32) -> bool {
    let tile = Position::new(x, y);
    ecs.query::<(Entity, &MoveGoal)>()
        .iter()
        .any(|(other, goal)| other != unit && goal.slot == Some(tile))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy(index: u32) -> Entity {
        // hecs handles are `(id, generation)` pairs; a nonzero generation is
        // valid, so no ECS is needed to build one.
        Entity::from_bits((1u64 << 32) | (u64::from(index) + 1)).expect("valid entity bits")
    }

    #[test]
    fn slot_ring_order_matches_the_placement_probe() {
        let placement = Placement::new();
        let mut slots = Vec::new();
        collect_slots(&placement, Position::new(40, 50), 9, &mut slots);
        let expected = [
            (40, 50),
            (39, 49),
            (40, 49),
            (41, 49),
            (39, 50),
            (41, 50),
            (39, 51),
            (40, 51),
            (41, 51),
        ];
        assert_eq!(
            slots
                .iter()
                .map(|slot| (slot.x, slot.y))
                .collect::<Vec<_>>(),
            expected
        );
    }

    #[test]
    fn an_exhausted_map_assigns_no_slots() {
        let mut placement = Placement::new();
        let entity = dummy(0);
        for y in 0..MAP_H {
            for x in 0..MAP_W {
                assert!(placement.place_unit(entity, Position::new(x, y)));
            }
        }
        let mut slots = Vec::new();
        collect_slots(&placement, Position::new(10, 10), 4, &mut slots);
        assert!(slots.is_empty(), "no free tile means no slot");

        let units = [(StableId::new(0), entity, Position::new(10, 10))];
        assert_eq!(assign_slots(&units, &slots), vec![None]);
    }
}
