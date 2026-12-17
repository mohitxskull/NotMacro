//! Formation goals in the save payload: round trip, legacy, corruption.

use notmacro_engine::prelude::{EntityHandle as Entity, PersistenceError, Position, Snapshot};

use crate::world::{Game, MoveGoal, StableId, UnitKind, MAP_H, MAP_W, PLAYER_TEAM};

/// One unit's `(stable id, slot, blocked)` formation goal.
type GoalRow = (u64, Option<(i32, i32)>, u16);

/// Canonical formation-goal dump, sorted by stable id.
fn goals(game: &Game) -> Vec<GoalRow> {
    let mut goals: Vec<_> = game
        .ecs()
        .query::<(&StableId, &MoveGoal)>()
        .iter()
        .map(|(id, goal)| {
            (
                id.get(),
                goal.slot.map(|slot| (slot.x, slot.y)),
                goal.blocked,
            )
        })
        .collect();
    goals.sort_unstable();
    goals
}

#[test]
fn formation_goals_round_trip_and_legacy_saves_have_none() {
    let mut game = Game::empty(7);
    for index in 0..8 {
        game.spawn_unit_at(
            PLAYER_TEAM,
            UnitKind::Infantry,
            Position::new(20 + index, 20),
        );
    }
    game.select_in_rect(0, 0, MAP_W - 1, MAP_H - 1);
    game.issue_move(80, 80);
    let expected = goals(&game);
    assert!(
        expected.iter().any(|(_, slot, _)| slot.is_some()),
        "the order assigned slots"
    );
    // A restored world rebuilds fog from the entities; do the same here so
    // the checksums are comparable (`Game::empty` starts with no fog pass).
    game.rebuild_fog();

    let mut bytes = Vec::new();
    game.snapshot(&mut bytes);
    let loaded = Game::from_snapshot(game.sim().seed, &bytes).expect("valid snapshot");
    assert_eq!(goals(&loaded), expected, "each unit keeps its goal");
    assert_eq!(loaded.checksum(), game.checksum());

    // The previous payload version predates the goal component: it restores
    // with none, exactly like the old single-destination behaviour.
    let bytes = game.encode_snapshot_version(5).expect("encode v5");
    let loaded = Game::from_snapshot(game.sim().seed, &bytes).expect("v5 restores");
    assert!(goals(&loaded)
        .iter()
        .all(|(_, slot, blocked)| slot.is_none() && *blocked == 0));
}

#[test]
fn a_nonzero_blocked_counter_round_trips_through_the_container() {
    let mut game = Game::empty(9);
    let entity = game.spawn_unit_at(PLAYER_TEAM, UnitKind::Infantry, Position::new(30, 30));
    *game.ecs_mut().get_mut::<MoveGoal>(entity).expect("goal") = MoveGoal {
        slot: Some(Position::new(30, 31)),
        blocked: 7,
    };
    game.rebuild_fog();
    let expected = goals(&game);
    assert!(expected.iter().any(|(_, _, blocked)| *blocked == 7));

    let mut bytes = Vec::new();
    game.snapshot(&mut bytes);
    let loaded = Game::from_snapshot(game.sim().seed, &bytes).expect("valid snapshot");
    assert_eq!(goals(&loaded), expected, "the blocked counter is state");
}

#[test]
fn a_corrupt_formation_goal_is_rejected() {
    let mut game = Game::empty(8);
    game.spawn_unit_at(PLAYER_TEAM, UnitKind::Infantry, Position::new(10, 10));
    let entity = game
        .ecs()
        .query::<(Entity, &MoveGoal)>()
        .iter()
        .map(|(entity, _)| entity)
        .next()
        .expect("a unit");
    *game.ecs_mut().get_mut::<MoveGoal>(entity).expect("goal") = MoveGoal {
        slot: Some(Position::new(MAP_W, 0)),
        blocked: 0,
    };
    let mut bytes = Vec::new();
    game.snapshot(&mut bytes);
    assert!(
        matches!(
            Game::empty(8).restore(&bytes),
            Err(PersistenceError::InvalidState { .. })
        ),
        "an out-of-map goal tile must be rejected"
    );
}
