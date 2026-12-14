use super::super::*;

#[test]
fn starting_buildings_exist_for_both_teams() {
    let game = Game::new(3);
    assert_eq!(game.building_count(PLAYER_TEAM), 2);
    assert_eq!(game.building_count(AI_TEAM), 2);
}

#[test]
fn economy_accrues_hq_income_on_period_boundaries() {
    let mut game = Game::new(42);
    let start = economy::STARTING_MINERALS;
    assert_eq!(game.resources(PLAYER_TEAM).minerals(), start);

    for _ in 0..29 {
        game.tick();
    }
    assert_eq!(game.resources(PLAYER_TEAM).minerals(), start);

    game.tick(); // tick 30: one HQ pays out
    assert_eq!(game.resources(PLAYER_TEAM).minerals(), start + 5);

    for _ in 0..30 {
        game.tick(); // tick 60: second payout
    }
    assert_eq!(game.resources(PLAYER_TEAM).minerals(), start + 10);
}

#[test]
fn production_queue_costs_and_completes() {
    let mut game = Game::new(5);
    let before = game.resources(PLAYER_TEAM).minerals();
    assert!(game.queue_unit(PLAYER_TEAM, UnitKind::Infantry));
    assert_eq!(
        game.resources(PLAYER_TEAM).minerals(),
        before - production::INFANTRY_COST
    );
    assert_eq!(game.queue_len(PLAYER_TEAM), 1);

    let mut produced = false;
    for _ in 0..production::INFANTRY_BUILD_TICKS {
        game.tick();
        if game.drain_build_events().iter().any(
            |event| matches!(event, BuildEvent::UnitProduced { team, .. } if *team == PLAYER_TEAM),
        ) {
            produced = true;
        }
    }
    assert!(produced, "queued infantry never finished");
    assert_eq!(game.queue_len(PLAYER_TEAM), 0);
}

#[test]
fn queue_rejects_unaffordable_orders() {
    let mut game = Game::new(8);
    assert!(game.queue_unit(PLAYER_TEAM, UnitKind::Tank));
    assert!(game.queue_unit(PLAYER_TEAM, UnitKind::Tank));
    assert_eq!(
        game.resources(PLAYER_TEAM).minerals(),
        economy::STARTING_MINERALS - 2 * production::TANK_COST
    );
    // Only 20 minerals left: a third tank is unaffordable, infantry is not.
    assert!(!game.queue_unit(PLAYER_TEAM, UnitKind::Tank));
    assert!(game.queue_unit(PLAYER_TEAM, UnitKind::Infantry));
    assert_eq!(game.resources(PLAYER_TEAM).minerals(), 0);
    assert_eq!(game.queue_len(PLAYER_TEAM), 3);
}

#[test]
fn ai_is_deterministic_and_produces_units() {
    let mut a = Game::new(0xABCD);
    let mut b = Game::new(0xABCD);
    let mut ai_produced = false;
    for _ in 0..250 {
        a.tick();
        b.tick();
        if a.drain_build_events()
            .iter()
            .any(|event| matches!(event, BuildEvent::UnitProduced { team, .. } if *team == AI_TEAM))
        {
            ai_produced = true;
        }
    }
    assert!(ai_produced, "AI never produced a unit");
    for _ in 0..110 {
        a.tick();
        b.tick();
    }
    assert_eq!(a.checksum(), b.checksum());
}
