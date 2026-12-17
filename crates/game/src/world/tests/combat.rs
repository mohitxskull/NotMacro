use super::super::map::{tile_index, TILE_FOREST};
use super::super::*;
use notmacro_engine::prelude::{EntityHandle as Entity, Health, Position};

#[test]
fn combat_produces_events_and_casualties() {
    let mut game = Game::new(7);
    let initial = game.unit_count();
    let mut events = 0usize;
    for _ in 0..240 {
        game.tick();
        events += game.drain_events().len();
    }
    assert!(events > 0, "no combat events were generated");
    assert!(game.unit_count() < initial, "no unit died in the match");
}

fn zero_buildings(game: &mut Game, team: u8, kind: BuildingKind) {
    let targets: Vec<_> = game
        .ecs()
        .query::<(notmacro_engine::prelude::EntityHandle, &Building)>()
        .iter()
        .filter(|(_, building)| building.team() == team && building.kind() == kind)
        .map(|(entity, _)| entity)
        .collect();
    assert!(!targets.is_empty());
    for entity in targets {
        let max = game.ecs().get::<Health>(entity).unwrap().max;
        *game.ecs_mut().get_mut::<Health>(entity).unwrap() = Health { current: 0, max };
    }
}

#[test]
fn outcome_transitions_on_hq_destruction() {
    let mut game = Game::new(11);
    assert_eq!(game.outcome(), GameOutcome::Ongoing);
    zero_buildings(&mut game, PLAYER_TEAM, BuildingKind::Hq);
    game.tick();
    assert_eq!(game.outcome(), GameOutcome::PlayerLost);

    let mut game = Game::new(11);
    zero_buildings(&mut game, AI_TEAM, BuildingKind::Hq);
    game.tick();
    assert_eq!(game.outcome(), GameOutcome::PlayerWon);
}

// --- Target acquisition, retention and line of sight -----------------------

fn spawn(game: &mut Game, team: u8, kind: UnitKind, x: i32, y: i32) -> Entity {
    game.spawn_unit_at(team, kind, Position::new(x, y));
    game.ecs()
        .query::<(Entity, &Position)>()
        .iter()
        .find(|(_, position)| **position == Position::new(x, y))
        .map(|(entity, _)| entity)
        .expect("freshly spawned unit is queryable")
}

fn stable(game: &Game, entity: Entity) -> StableId {
    *game.ecs().get::<StableId>(entity).expect("stable id")
}

fn target(game: &Game, entity: Entity) -> Option<StableId> {
    game.ecs()
        .get::<CombatTarget>(entity)
        .expect("combat target")
        .0
}

fn set_order(game: &mut Game, entity: Entity, value: Order) {
    *game.ecs_mut().get_mut::<Order>(entity).expect("order") = value;
}

fn set_target(game: &mut Game, entity: Entity, value: Option<StableId>) {
    *game
        .ecs_mut()
        .get_mut::<CombatTarget>(entity)
        .expect("combat target") = CombatTarget(value);
}

/// Runs only the combat pass (broadphase rebuild, acquisition, projectiles).
///
/// Movement is deliberately skipped so a test can hold every unit at an exact
/// distance and observe the target decision itself.
fn combat_tick(game: &mut Game) {
    game.build_spatial_grid();
    game.combat_system();
}

/// One shooter and one stationary enemy at `distance`, run for two combat
/// ticks. Asserts the target state does not flip between the ticks and returns
/// whether a target was acquired.
fn acquired_stable(kind: UnitKind, order: Order, distance: i32) -> bool {
    let mut game = Game::empty(7);
    let unit = spawn(&mut game, PLAYER_TEAM, kind, 80, 80);
    let enemy = spawn(&mut game, 1, kind, 80 + distance, 80);
    set_order(&mut game, enemy, Order::Hold);
    set_order(&mut game, unit, order);
    combat_tick(&mut game);
    let first = target(&game, unit);
    combat_tick(&mut game);
    let second = target(&game, unit);
    assert_eq!(
        first, second,
        "{kind:?} under {order:?} at {distance} flipped {first:?} -> {second:?}"
    );
    first.is_some()
}

const DISTANCES: [i32; 5] = [12, 13, 14, 20, 24];

#[test]
fn idle_acquires_at_perception_and_retains_to_the_chase_cap() {
    // Infantry perceive 12 and keep a target to the 14-tile chase cap; tanks
    // perceive 13 (their gun outranges sight) and keep one to 26.
    let infantry = [true, false, false, false, false];
    let tanks = [true, true, false, false, false];
    for (index, &distance) in DISTANCES.iter().enumerate() {
        assert_eq!(
            acquired_stable(UnitKind::Infantry, Order::Idle, distance),
            infantry[index],
            "infantry Idle at {distance}"
        );
        assert_eq!(
            acquired_stable(UnitKind::Tank, Order::Idle, distance),
            tanks[index],
            "tank Idle at {distance}"
        );
    }
}

#[test]
fn attack_move_matches_idle_acquisition() {
    let order = Order::AttackMoveTo { x: 0, y: 80 };
    for (index, &distance) in DISTANCES.iter().enumerate() {
        assert_eq!(
            acquired_stable(UnitKind::Infantry, order, distance),
            [true, false, false, false, false][index],
            "infantry AttackMove at {distance}"
        );
        assert_eq!(
            acquired_stable(UnitKind::Tank, order, distance),
            [true, true, false, false, false][index],
            "tank AttackMove at {distance}"
        );
    }
}

#[test]
fn hold_acquires_at_perception_but_move_to_only_in_range() {
    for (index, &distance) in DISTANCES.iter().enumerate() {
        // Hold searches perception (infantry 12, tank 13); it never chases.
        assert_eq!(
            acquired_stable(UnitKind::Infantry, Order::Hold, distance),
            [true, false, false, false, false][index],
            "infantry Hold at {distance}"
        );
        assert_eq!(
            acquired_stable(UnitKind::Tank, Order::Hold, distance),
            [true, true, false, false, false][index],
            "tank Hold at {distance}"
        );
        // MoveTo keeps travelling: it only engages what it can already fire
        // at (infantry 7, tank 13).
        assert_eq!(
            acquired_stable(UnitKind::Infantry, Order::MoveTo { x: 0, y: 80 }, distance),
            [false, false, false, false, false][index],
            "infantry MoveTo at {distance}"
        );
        assert_eq!(
            acquired_stable(UnitKind::Tank, Order::MoveTo { x: 0, y: 80 }, distance),
            [true, true, false, false, false][index],
            "tank MoveTo at {distance}"
        );
    }
}

#[test]
fn idle_chases_only_inside_the_cap() {
    let mut game = Game::empty(9);
    let unit = spawn(&mut game, PLAYER_TEAM, UnitKind::Infantry, 80, 80);
    let enemy = spawn(&mut game, 1, UnitKind::Infantry, 80, 92);
    set_order(&mut game, enemy, Order::Hold);
    set_order(&mut game, unit, Order::Idle);
    combat_tick(&mut game);
    assert_eq!(target(&game, unit), Some(stable(&game, enemy)));

    // Just past 2x the 7-tile range: dropped even though still in perception.
    *game.ecs_mut().get_mut::<Position>(enemy).expect("position") = Position::new(80, 95);
    combat_tick(&mut game);
    assert_eq!(
        target(&game, unit),
        None,
        "an Idle target beyond the chase cap must be dropped"
    );
}

#[test]
fn hold_and_idle_do_not_acquire_beyond_perception() {
    for order in [
        Order::Hold,
        Order::Idle,
        Order::AttackMoveTo { x: 0, y: 80 },
    ] {
        let mut game = Game::empty(4);
        let unit = spawn(&mut game, PLAYER_TEAM, UnitKind::Tank, 80, 80);
        let enemy = spawn(&mut game, 1, UnitKind::Tank, 80, 100);
        set_order(&mut game, enemy, Order::Hold);
        set_order(&mut game, unit, order);
        combat_tick(&mut game);
        assert_eq!(target(&game, unit), None, "{order:?} acquired at 20 tiles");
    }
}

#[test]
fn move_to_retaliates_against_an_adjacent_attacker() {
    let mut game = Game::empty(5);
    let unit = spawn(&mut game, PLAYER_TEAM, UnitKind::Infantry, 80, 80);
    let stale = spawn(&mut game, 1, UnitKind::Infantry, 80, 92);
    let close = spawn(&mut game, 1, UnitKind::Infantry, 81, 80);
    set_order(&mut game, stale, Order::Hold);
    set_order(&mut game, close, Order::Hold);
    set_order(&mut game, unit, Order::MoveTo { x: 40, y: 80 });
    let stale_id = stable(&game, stale);
    set_target(&mut game, unit, Some(stale_id));

    combat_tick(&mut game);
    assert_eq!(
        target(&game, unit),
        Some(stable(&game, close)),
        "a stale far target must not block retaliation"
    );
}

#[test]
fn an_opaque_tile_blocks_target_acquisition() {
    let mut game = Game::empty(6);
    let unit = spawn(&mut game, PLAYER_TEAM, UnitKind::Infantry, 80, 80);
    let enemy = spawn(&mut game, 1, UnitKind::Infantry, 80, 91);
    set_order(&mut game, enemy, Order::Hold);
    set_order(&mut game, unit, Order::Idle);

    combat_tick(&mut game);
    assert_eq!(target(&game, unit), Some(stable(&game, enemy)));

    set_target(&mut game, unit, None);
    game.world.tiles[tile_index(80, 85)] = TILE_FOREST;
    combat_tick(&mut game);
    assert_eq!(
        target(&game, unit),
        None,
        "forest between the units must block acquisition"
    );

    game.world.tiles[tile_index(80, 85)] = TILE_GRASS;
    combat_tick(&mut game);
    assert_eq!(target(&game, unit), Some(stable(&game, enemy)));
}

#[test]
fn a_building_blocks_target_acquisition() {
    let mut game = Game::empty(8);
    let unit = spawn(&mut game, PLAYER_TEAM, UnitKind::Infantry, 80, 80);
    let enemy = spawn(&mut game, 1, UnitKind::Infantry, 80, 91);
    set_order(&mut game, enemy, Order::Hold);
    set_order(&mut game, unit, Order::Idle);

    let wall = game.spawn_building(BuildingKind::Barracks, PLAYER_TEAM, 80, 85);
    combat_tick(&mut game);
    assert_eq!(
        target(&game, unit),
        None,
        "a building between the units must block acquisition"
    );

    assert!(game.despawn_tracked(wall));
    combat_tick(&mut game);
    assert_eq!(target(&game, unit), Some(stable(&game, enemy)));
}

#[test]
fn combat_targeting_is_deterministic() {
    let run = || {
        let mut game = Game::empty(10);
        let unit = spawn(&mut game, PLAYER_TEAM, UnitKind::Tank, 80, 80);
        for (x, y) in [(80, 92), (80, 91), (84, 80)] {
            let enemy = spawn(&mut game, 1, UnitKind::Infantry, x, y);
            set_order(&mut game, enemy, Order::Hold);
        }
        set_order(&mut game, unit, Order::AttackMoveTo { x: 0, y: 80 });
        combat_tick(&mut game);
        combat_tick(&mut game);
        (target(&game, unit), game.checksum())
    };
    assert_eq!(run(), run());
}
