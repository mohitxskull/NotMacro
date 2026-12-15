use super::super::*;
use notmacro_engine::prelude::Health;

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
