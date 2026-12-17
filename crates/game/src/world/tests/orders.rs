//! Order intent vs. combat state: travel, engagement and halt behaviour.

use super::super::*;
use notmacro_engine::prelude::{EntityHandle as Entity, Health, Position, Snapshot};

use crate::world::combat::attack_range;
use crate::world::fog::VISION;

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

fn position(game: &Game, entity: Entity) -> Position {
    *game.ecs().get::<Position>(entity).expect("position")
}

fn order(game: &Game, entity: Entity) -> Order {
    *game.ecs().get::<Order>(entity).expect("order")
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

fn set_health(game: &mut Game, entity: Entity, current: i32) {
    let max = game.ecs().get::<Health>(entity).expect("health").max;
    *game.ecs_mut().get_mut::<Health>(entity).expect("health") = Health { current, max };
}

/// One mover engaging a stationary enemy that sits outside firing range.
fn engagement(order: Order) -> (Game, Entity, Entity) {
    let mut game = Game::empty(3);
    let mover = spawn(&mut game, PLAYER_TEAM, UnitKind::Infantry, 10, 10);
    let enemy = spawn(&mut game, 1, UnitKind::Infantry, 10, 20);
    set_order(&mut game, enemy, Order::Hold);
    set_order(&mut game, mover, order);
    let enemy_id = stable(&game, enemy);
    set_target(&mut game, mover, Some(enemy_id));
    (game, mover, enemy)
}

#[test]
fn move_under_fire_keeps_advancing() {
    let mut game = Game::empty(1);
    let mover = spawn(&mut game, PLAYER_TEAM, UnitKind::Infantry, 10, 10);
    let enemy = spawn(&mut game, 1, UnitKind::Infantry, 14, 10);
    set_order(&mut game, enemy, Order::Hold);
    set_order(&mut game, mover, Order::MoveTo { x: 40, y: 10 });
    // A live enemy in range is the target; travel must ignore it.
    let enemy_id = stable(&game, enemy);
    set_target(&mut game, mover, Some(enemy_id));

    let start = position(&game, mover);
    for _ in 0..20 {
        game.tick();
    }
    let end = position(&game, mover);
    assert!(
        end.x > start.x + 4,
        "MoveTo stopped under fire: {start:?} -> {end:?}"
    );
}

#[test]
fn move_never_diverts_toward_a_target() {
    let (mut game, mover, _) = engagement(Order::MoveTo { x: 30, y: 10 });
    for _ in 0..12 {
        game.tick();
    }
    let end = position(&game, mover);
    assert!(end.x > 10, "the mover did not travel: {end:?}");
    assert_eq!(
        end.y, 10,
        "MoveTo diverted off its horizontal path: {end:?}"
    );
}

#[test]
fn attack_move_resumes_after_the_target_dies() {
    let (mut game, mover, enemy) = engagement(Order::AttackMoveTo { x: 0, y: 10 });
    for _ in 0..3 {
        game.tick();
    }
    let chasing = position(&game, mover);
    assert!(chasing.y > 10, "AttackMove did not pursue: {chasing:?}");

    // Kill the target; cleanup removes it on the next tick.
    set_health(&mut game, enemy, 0);
    game.tick();

    for _ in 0..80 {
        game.tick();
    }
    assert_eq!(
        order(&game, mover),
        Order::Idle,
        "arriving with no target must end the travel intent"
    );
    assert_eq!(
        position(&game, mover).x,
        0,
        "did not resume the destination"
    );
}

#[test]
fn move_and_attack_move_differ_observably() {
    let (mut moving, move_unit, _) = engagement(Order::MoveTo { x: 30, y: 10 });
    let (mut attacking, attack_unit, _) = engagement(Order::AttackMoveTo { x: 30, y: 10 });
    for _ in 0..10 {
        moving.tick();
        attacking.tick();
    }
    assert_ne!(
        position(&moving, move_unit),
        position(&attacking, attack_unit),
        "MoveTo and AttackMoveTo must steer differently"
    );
    assert_ne!(
        moving.checksum(),
        attacking.checksum(),
        "the intents and their combat state must hash differently"
    );
}

#[test]
fn stop_holds_position_and_keeps_fighting() {
    let mut game = Game::empty(2);
    let unit = spawn(&mut game, PLAYER_TEAM, UnitKind::Infantry, 10, 10);
    let enemy = spawn(&mut game, 1, UnitKind::Infantry, 13, 10);
    set_order(&mut game, enemy, Order::Hold);
    set_order(&mut game, unit, Order::MoveTo { x: 50, y: 50 });
    *game.ecs_mut().get_mut::<Selected>(unit).expect("selected") = Selected(true);

    game.push_command(PlayerCommand::Stop);
    game.tick();
    assert_eq!(order(&game, unit), Order::Hold);
    let held = position(&game, unit);
    for _ in 0..30 {
        game.tick();
    }
    assert_eq!(
        position(&game, unit),
        held,
        "a stopped unit must not displace"
    );
    assert!(
        game.ecs().get::<Health>(enemy).expect("health").current
            < game.ecs().get::<Health>(enemy).expect("health").max,
        "a stopped unit must keep shooting in range"
    );
}

#[test]
fn hold_acquires_but_never_chases() {
    let mut game = Game::empty(5);
    let unit = spawn(&mut game, PLAYER_TEAM, UnitKind::Infantry, 10, 10);
    // Within sight (24) and the chase cap (14), but outside firing range (7):
    // an Idle unit would close in, a Hold unit must stay put.
    spawn(&mut game, 1, UnitKind::Infantry, 10, 22);
    set_order(&mut game, unit, Order::Hold);

    for _ in 0..30 {
        game.tick();
    }
    assert_eq!(position(&game, unit), Position::new(10, 10));
    assert!(
        target(&game, unit).is_some(),
        "Hold still acquires in sight; it just never chases"
    );
}

#[test]
fn stop_clears_a_target_out_of_reach() {
    let mut game = Game::empty(4);
    let unit = spawn(&mut game, PLAYER_TEAM, UnitKind::Infantry, 10, 10);
    let far = spawn(&mut game, 1, UnitKind::Infantry, 200, 200);
    set_order(&mut game, unit, Order::MoveTo { x: 50, y: 50 });
    let far_id = stable(&game, far);
    set_target(&mut game, unit, Some(far_id));
    *game.ecs_mut().get_mut::<Selected>(unit).expect("selected") = Selected(true);

    game.push_command(PlayerCommand::Stop);
    game.tick();

    assert_eq!(order(&game, unit), Order::Hold);
    assert_eq!(
        target(&game, unit),
        None,
        "Stop must clear the target, and Hold re-acquires only in sight"
    );
}

#[test]
fn save_load_preserves_intent_and_combat_target() {
    let mut game = Game::new(7);
    let units: Vec<(Entity, StableId)> = game
        .ecs()
        .query::<(Entity, &StableId, &UnitKind)>()
        .iter()
        .map(|(entity, stable, _)| (entity, *stable))
        .collect();
    let (unit, unit_id) = units[0];
    // A combat target is always an enemy: restore rejects a target that
    // resolves to the unit itself or to an allied entity.
    let enemy_id = game
        .ecs()
        .query::<(&StableId, &Team)>()
        .iter()
        .find(|(_, team)| team.0 != PLAYER_TEAM)
        .map(|(stable, _)| *stable)
        .expect("the AI army is present");

    set_order(&mut game, unit, Order::AttackMoveTo { x: 12, y: 34 });
    set_target(&mut game, unit, Some(enemy_id));

    let mut bytes = Vec::new();
    game.snapshot(&mut bytes);
    let loaded = Game::from_snapshot(game.sim().seed, &bytes).expect("valid snapshot");
    let restored = loaded
        .identity
        .index
        .get(unit_id)
        .expect("stable id restored");

    assert_eq!(
        order(&loaded, restored),
        Order::AttackMoveTo { x: 12, y: 34 }
    );
    assert_eq!(target(&loaded, restored), Some(enemy_id));
}

#[test]
fn attack_move_resumes_when_the_target_escapes_the_chase_cap() {
    let (mut game, mover, enemy) = engagement(Order::AttackMoveTo { x: 0, y: 10 });
    for _ in 0..3 {
        game.tick();
    }
    assert!(target(&game, mover).is_some(), "the enemy was engaged");
    assert!(position(&game, mover).y > 10, "AttackMove pursued it");

    // Teleport the target far beyond the chase cap: combat must drop it.
    *game
        .ecs_mut()
        .get_mut::<Position>(enemy)
        .expect("enemy position") = Position::new(10, 200);
    game.tick();
    assert_eq!(
        target(&game, mover),
        None,
        "a target beyond the chase cap must be cleared"
    );
    assert_eq!(
        order(&game, mover),
        Order::AttackMoveTo { x: 0, y: 10 },
        "the travel intent must survive the dropped target"
    );

    let before = position(&game, mover);
    for _ in 0..12 {
        game.tick();
    }
    assert!(
        position(&game, mover).x < before.x,
        "AttackMove did not resume the destination after the escape"
    );
}

#[test]
fn acquisition_radii_follow_sight_and_the_chase_cap() {
    let range = attack_range(UnitKind::Infantry);
    let cap = range * 2;

    // Inside sight: both intents acquire. Only the chasing intent (Idle)
    // closes in; Hold stays put.
    let mut held = Game::empty(5);
    let hold_unit = spawn(&mut held, PLAYER_TEAM, UnitKind::Infantry, 10, 10);
    let mut idle = Game::empty(5);
    let idle_unit = spawn(&mut idle, PLAYER_TEAM, UnitKind::Infantry, 10, 10);
    spawn(&mut held, 1, UnitKind::Infantry, 10, 10 + VISION);
    spawn(&mut idle, 1, UnitKind::Infantry, 10, 10 + VISION);
    set_order(&mut held, hold_unit, Order::Hold);
    held.tick();
    assert!(
        target(&held, hold_unit).is_some(),
        "Hold acquires inside sight"
    );
    assert_eq!(position(&held, hold_unit), Position::new(10, 10));
    // Movement runs before combat, so the target is acquired at the end of
    // the first tick and chased from the next step opportunity on.
    for _ in 0..6 {
        idle.tick();
    }
    assert!(target(&idle, idle_unit).is_some(), "Idle acquires too");
    assert!(
        position(&idle, idle_unit).y > 10,
        "Idle is a chasing intent and closes in"
    );

    // Between sight and the chase cap: neither intent acquires, so no intent
    // can acquire and drop a target in the same tick.
    let between = VISION + 1;
    assert!(between <= cap, "the gap must be inside the chase cap");
    let mut game = Game::empty(6);
    let unit = spawn(&mut game, PLAYER_TEAM, UnitKind::Infantry, 10, 10);
    spawn(&mut game, 1, UnitKind::Infantry, 10, 10 + between);
    set_order(&mut game, unit, Order::Idle);
    for _ in 0..3 {
        game.tick();
        assert_eq!(
            target(&game, unit),
            None,
            "a target outside sight is never acquired, even inside the cap"
        );
    }
    assert_eq!(position(&game, unit), Position::new(10, 10));

    // Far outside both radii: still nothing.
    let mut game = Game::empty(6);
    let unit = spawn(&mut game, PLAYER_TEAM, UnitKind::Infantry, 10, 10);
    spawn(&mut game, 1, UnitKind::Infantry, 10, 10 + cap + 6);
    set_order(&mut game, unit, Order::Hold);
    game.tick();
    assert_eq!(target(&game, unit), None);
}
