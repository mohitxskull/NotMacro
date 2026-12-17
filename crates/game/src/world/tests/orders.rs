//! Order intent vs. combat state: travel, engagement and halt behaviour.

use super::super::*;
use notmacro_engine::prelude::{EntityHandle as Entity, Health, Position, Snapshot};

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
    let (_, other_id) = units[1];

    set_order(&mut game, unit, Order::AttackMoveTo { x: 12, y: 34 });
    set_target(&mut game, unit, Some(other_id));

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
    assert_eq!(target(&loaded, restored), Some(other_id));
}
