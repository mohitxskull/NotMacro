//! Formation slots for group travel orders.
//!
//! A travel order keeps one shared destination (the region centre) so every
//! unit follows one flow field. Slots spread the group over distinct free
//! tiles near that centre: with a single success tile the first arrival owned
//! it forever and every other unit waited.

use std::collections::BTreeSet;

use notmacro_engine::prelude::{Ecs, EntityHandle as Entity, Position};

use super::super::ComponentGraph;
use crate::world::map::{tile_index, MAP_H, MAP_W};
use crate::world::placement::Placement;
use crate::world::scratch::TileStamps;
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
/// construction. `accept` additionally rejects a free tile (unreachable from
/// the group centre, or already targeted by a unit outside this order). Stops
/// early when `count` are found or the map is exhausted.
pub(super) fn collect_slots(
    placement: &Placement,
    origin: Position,
    count: usize,
    accept: impl Fn(i32, i32) -> bool,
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
                if placement.is_free_for_unit(x, y) && accept(x, y) {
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
/// just outside the ring is adjacent and reachable instead. The region is
/// exactly `region_radius(goal.slot) + REGION_MARGIN`, i.e. the slot's own
/// Chebyshev offset from the centre plus `2 * REGION_MARGIN`: one margin is
/// already inside [`region_radius`] (the switch radius), and the extra margin
/// lets a reassigned slot sit just outside that switch boundary. Tiles are
/// visited in the same row-major ring order as [`collect_slots`]. The unit's
/// current slot is skipped: it is exactly the one it cannot reach. Tiles
/// reserved this tick or already targeted by another unit in `claimed` are
/// skipped too, so two units never converge on one slot.
///
/// `claimed` is the slot set gathered once per movement tick (plus every slot
/// assigned by an earlier reassignment this tick), not an ECS scan per
/// candidate: the scan stays `O(R^2)` instead of `O(R^2 * entities)`.
///
/// Returns `None` when the region is full, in which case the caller leaves the
/// unit waiting with its blocked counter.
pub(super) fn reassign_slot(
    placement: &Placement,
    centre: (i32, i32),
    pos: Position,
    goal: MoveGoal,
    claimed: &TileStamps,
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
                if !placement.is_free_for_unit(x, y) || placement.is_reserved(x, y) {
                    continue;
                }
                if claimed.contains(tile_index(x, y)) {
                    continue;
                }
                return Some(candidate);
            }
        }
    }
    None
}

/// Whether any selected unit's level-0 component reaches the destination.
///
/// Origins are visited in `StableId` order and only one representative per
/// distinct component is considered (deduplicated into a small vector, so
/// there is no hash-order dependence). The group is rejected only when no
/// origin component can reach the destination's. An empty graph (a fresh
/// `Game::empty`) has no components to consult, so the flow field is the only
/// oracle and the group is accepted.
pub(super) fn group_can_reach(
    graph: &ComponentGraph,
    target: (i32, i32),
    units: &[UnitOrigin],
) -> bool {
    if graph.is_empty() {
        return true;
    }
    let Some(goal) = graph.component_at(target.0, target.1) else {
        return false;
    };
    let mut seen: Vec<u32> = Vec::new();
    for (_, _, pos) in units {
        let Some(component) = graph.component_at(pos.x, pos.y) else {
            continue;
        };
        if seen.contains(&component) {
            continue;
        }
        if component == goal {
            return true;
        }
        seen.push(component);
    }
    false
}

/// Distinct formation slots for a group order centred on `centre`.
///
/// A free tile is accepted only when it is reachable from the centre's
/// component (a slot behind a wall would be assigned but never reached) and no
/// unit outside this order already targets it as its own slot (a new order must
/// not steal a tile another unit is still walking to). With no graph yet, only
/// the outside-slot filter applies.
pub(super) fn order_slots(
    graph: &ComponentGraph,
    ecs: &Ecs,
    placement: &Placement,
    centre: Position,
    units: &[UnitOrigin],
) -> Vec<Position> {
    let ordered: BTreeSet<StableId> = units.iter().map(|(stable, _, _)| *stable).collect();
    let outside: BTreeSet<(i32, i32)> = ecs
        .query::<(&StableId, &MoveGoal)>()
        .iter()
        .filter(|(stable, _)| !ordered.contains(stable))
        .filter_map(|(_, goal)| goal.slot)
        .map(|slot| (slot.x, slot.y))
        .collect();
    let goal_component = if graph.is_empty() {
        None
    } else {
        graph.component_at(centre.x, centre.y)
    };
    let mut slots = Vec::new();
    collect_slots(
        placement,
        centre,
        units.len(),
        |x, y| {
            if outside.contains(&(x, y)) {
                return false;
            }
            match goal_component {
                None => true,
                Some(component) => graph.component_at(x, y) == Some(component),
            }
        },
        &mut slots,
    );
    slots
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
        collect_slots(
            &placement,
            Position::new(40, 50),
            9,
            |_, _| true,
            &mut slots,
        );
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
        collect_slots(
            &placement,
            Position::new(10, 10),
            4,
            |_, _| true,
            &mut slots,
        );
        assert!(slots.is_empty(), "no free tile means no slot");

        let units = [(StableId::new(0), entity, Position::new(10, 10))];
        assert_eq!(assign_slots(&units, &slots), vec![None]);
    }
}
