//! Group travel orders: formation slots, reassignment and reachability.

use notmacro_engine::prelude::{EntityHandle as Entity, Position};

use super::super::*;
use super::{position_of, spawn_ordered};
use crate::world::map::{tile_index, TileKind};
use crate::world::{
    BuildingKind, Game, MoveGoal, Order, PlayerCommand, Selected, StableId, UnitKind, MAP_H, MAP_W,
    MOVE_GOAL_REASSIGN_ATTEMPTS, PLAYER_TEAM,
};

/// Spawns `count` infantry in a compact block and returns their entities.
fn spawn_blob(game: &mut Game, count: usize, origin: Position) -> Vec<Entity> {
    (0..count)
        .map(|index| {
            let pos = Position::new(
                origin.x + (index as i32 % 10),
                origin.y + (index as i32 / 10),
            );
            game.spawn_unit_at(PLAYER_TEAM, UnitKind::Infantry, pos)
        })
        .collect()
}

/// Spawns `count` infantry on a wide grid so paths do not interfere.
fn spawn_spread(game: &mut Game, count: usize, origin: Position, spacing: i32) -> Vec<Entity> {
    (0..count)
        .map(|index| {
            let pos = Position::new(
                origin.x + (index as i32 % 5) * spacing,
                origin.y + (index as i32 / 5) * spacing,
            );
            game.spawn_unit_at(PLAYER_TEAM, UnitKind::Infantry, pos)
        })
        .collect()
}

fn slot_of(game: &Game, entity: Entity) -> Option<Position> {
    game.ecs()
        .get::<MoveGoal>(entity)
        .expect("units carry a move goal")
        .slot
}

/// `(stable id, slot)` per unit, sorted: the slot result keyed by persistent
/// identity, independent of runtime handles.
fn slots_by_stable(game: &Game, units: &[Entity]) -> Vec<(u64, Option<(i32, i32)>)> {
    let mut rows: Vec<_> = units
        .iter()
        .map(|entity| {
            let stable = game
                .ecs()
                .get::<StableId>(*entity)
                .expect("stable id")
                .get();
            let slot = slot_of(game, *entity).map(|slot| (slot.x, slot.y));
            (stable, slot)
        })
        .collect();
    rows.sort_unstable();
    rows
}

fn sorted_slots(game: &Game, units: &[Entity]) -> Vec<(i32, i32)> {
    let mut slots: Vec<(i32, i32)> = units
        .iter()
        .filter_map(|entity| slot_of(game, *entity))
        .map(|slot| (slot.x, slot.y))
        .collect();
    slots.sort_unstable();
    slots
}

#[test]
fn a_sparse_group_each_reaches_a_distinct_tile_and_completes() {
    let mut game = Game::empty(21);
    let units = spawn_spread(&mut game, 20, Position::new(40, 40), 12);
    assert_eq!(game.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1), 20);

    let outcome = game.issue_move(120, 120);
    assert_eq!(outcome.ordered, 20);
    assert_eq!(outcome.unassigned, 0);
    let slots = sorted_slots(&game, &units);
    let mut distinct = slots.clone();
    distinct.dedup();
    assert_eq!(distinct.len(), 20, "every unit got its own slot");

    for _ in 0..600 {
        game.tick();
    }
    for entity in &units {
        assert_eq!(
            *game.ecs().get::<Order>(*entity).expect("order"),
            Order::Idle,
            "a unit is still travelling after the bound"
        );
    }
    let mut tiles: Vec<(i32, i32)> = units
        .iter()
        .map(|entity| {
            let pos = position_of(&game, *entity);
            (pos.x, pos.y)
        })
        .collect();
    let count = tiles.len();
    tiles.sort_unstable();
    tiles.dedup();
    assert_eq!(tiles.len(), count, "two units finished on one tile");
}

#[test]
fn a_dense_group_gets_unique_slots_and_no_two_units_target_one_tile() {
    // The playtest group: 311 units ordered onto one destination.
    let mut game = Game::empty(22);
    let units = spawn_blob(&mut game, 311, Position::new(30, 30));
    let selected = game.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1);
    assert_eq!(selected, 311);

    let outcome = game.issue_move(160, 160);
    assert_eq!(outcome.ordered, selected);
    let assigned = units
        .iter()
        .filter(|unit| slot_of(&game, **unit).is_some())
        .count();
    assert_eq!(
        assigned + outcome.unassigned,
        selected,
        "every selected unit is either assigned a slot or reported unassigned"
    );

    let mut slots = sorted_slots(&game, &units);
    assert_eq!(slots.len(), assigned);
    slots.dedup();
    assert_eq!(slots.len(), assigned, "two units target one tile");
}

#[test]
fn slots_avoid_buildings_and_standing_units() {
    let mut game = Game::empty(23);
    game.spawn_building(BuildingKind::Hq, PLAYER_TEAM, 120, 120);
    let units = spawn_blob(&mut game, 12, Position::new(110, 110));
    game.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1);

    let outcome = game.issue_move(120, 120);
    assert_eq!(outcome.ordered, 12);
    let mut seen = Vec::new();
    for entity in &units {
        let slot = slot_of(&game, *entity).expect("slot");
        assert!(
            game.scratch.placement.is_free_for_unit(slot.x, slot.y),
            "slot {slot:?} is occupied"
        );
        assert_ne!(slot, Position::new(120, 120), "slot is on the building");
        assert!(!seen.contains(&slot), "duplicate slot {slot:?}");
        seen.push(slot);
    }
}

#[test]
fn reinforcement_reassigns_cleanly_and_stop_clears_goals() {
    let mut game = Game::empty(24);
    let units = spawn_blob(&mut game, 12, Position::new(50, 50));
    game.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1);
    game.issue_move(80, 80);
    for _ in 0..20 {
        game.tick();
    }
    let first = sorted_slots(&game, &units);

    let outcome = game.issue_move(160, 120);
    assert_eq!(outcome.ordered, 12);
    let second = sorted_slots(&game, &units);
    assert_ne!(first, second, "a new order must replace the old slots");
    let mut distinct = second.clone();
    distinct.dedup();
    assert_eq!(distinct.len(), 12);

    game.push_command(PlayerCommand::Stop);
    game.tick();
    for entity in &units {
        assert_eq!(
            *game.ecs().get::<MoveGoal>(*entity).expect("goal"),
            MoveGoal::default(),
            "Stop must clear the formation goal"
        );
        assert_eq!(
            *game.ecs().get::<Order>(*entity).expect("order"),
            Order::Hold
        );
    }
}

#[test]
fn blocked_units_record_retries_instead_of_spinning() {
    let mut game = Game::empty(25);
    let unit = spawn_ordered(
        &mut game,
        PLAYER_TEAM,
        UnitKind::Infantry,
        Position::new(50, 50),
        Order::Idle,
    );
    // Box the unit in: every neighbour is a building, so no reassignment can
    // ever let it leave its tile.
    for (dx, dy) in [
        (0, -1),
        (1, 0),
        (0, 1),
        (-1, 0),
        (1, -1),
        (1, 1),
        (-1, 1),
        (-1, -1),
    ] {
        game.spawn_building(BuildingKind::Barracks, PLAYER_TEAM, 50 + dx, 50 + dy);
    }
    *game.ecs_mut().get_mut::<Selected>(unit).expect("selected") = Selected(true);
    let outcome = game.issue_move(100, 100);
    assert_eq!(outcome.ordered, 1);

    for _ in 0..80 {
        game.tick();
    }
    assert_eq!(position_of(&game, unit), Position::new(50, 50));
    let goal = *game.ecs().get::<MoveGoal>(unit).expect("goal");
    assert!(
        goal.blocked >= MOVE_GOAL_REASSIGN_ATTEMPTS,
        "a blocked unit must record its retries, got {goal:?}"
    );
}

#[test]
fn the_reachability_precheck_uses_every_origin_component() {
    // Wall off column 6: a unit left of it cannot reach the destination, one
    // right of it can.
    let mut game = Game::empty(26);
    let len = (MAP_W * MAP_H) as usize;
    let mut passable = vec![true; len];
    for y in 0..MAP_H {
        passable[tile_index(6, y)] = false;
    }
    let costs: Vec<u32> = game
        .world
        .tiles
        .iter()
        .map(|tile| TileKind::from_u8(*tile).move_cost())
        .collect();
    game.path.graph = ComponentGraph::build(MAP_W, MAP_H, &passable, &costs);

    // Member 0 is walled off, member 1 is fine: the group must still be ordered.
    spawn_ordered(
        &mut game,
        PLAYER_TEAM,
        UnitKind::Infantry,
        Position::new(5, 20),
        Order::Idle,
    );
    spawn_ordered(
        &mut game,
        PLAYER_TEAM,
        UnitKind::Infantry,
        Position::new(30, 20),
        Order::Idle,
    );
    game.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1);
    let outcome = game.issue_move(30, 30);
    assert_eq!(
        outcome.ordered, 2,
        "a group must not be rejected because member 0 is walled off"
    );

    // With every origin on the wrong side, the order is rejected.
    let mut game = Game::empty(27);
    game.path.graph = ComponentGraph::build(MAP_W, MAP_H, &passable, &costs);
    spawn_ordered(
        &mut game,
        PLAYER_TEAM,
        UnitKind::Infantry,
        Position::new(4, 20),
        Order::Idle,
    );
    spawn_ordered(
        &mut game,
        PLAYER_TEAM,
        UnitKind::Infantry,
        Position::new(5, 21),
        Order::Idle,
    );
    game.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1);
    let outcome = game.issue_move(30, 30);
    assert_eq!(outcome.ordered, 0);
    assert_eq!(outcome.unassigned, 0);
}

#[test]
fn identical_runs_produce_identical_slots_and_checksum() {
    let mut a = Game::empty(28);
    let mut b = Game::empty(28);
    let units_a = spawn_blob(&mut a, 40, Position::new(60, 60));
    let units_b = spawn_blob(&mut b, 40, Position::new(60, 60));
    a.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1);
    b.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1);
    a.issue_move(140, 100);
    b.issue_move(140, 100);
    assert_eq!(sorted_slots(&a, &units_a), sorted_slots(&b, &units_b));
    assert_eq!(a.checksum(), b.checksum());
}

mod dense;
