use super::super::*;
use notmacro_engine::prelude::{Health, Position};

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
fn dead_buildings_pay_no_income() {
    let mut game = Game::new(42);
    for _ in 0..29 {
        game.tick();
    }
    let (hq, _) = game
        .first_building(PLAYER_TEAM, BuildingKind::Hq)
        .expect("starting HQ");
    game.ecs.get_mut::<Health>(hq).expect("HQ health").current = 0;

    // A zeroed building is dead immediately, even before cleanup runs.
    assert_eq!(game.building_count(PLAYER_TEAM), 1);

    let before = game.resources(PLAYER_TEAM).minerals();
    game.tick(); // tick 30: the dead HQ must not pay out first
    assert_eq!(
        game.resources(PLAYER_TEAM).minerals(),
        before,
        "a dead HQ must not pay income"
    );
}

#[test]
fn production_never_stacks_or_loses_the_order_when_the_neighbourhood_is_full() {
    let mut game = Game::empty(9);
    game.economy.resources[PLAYER_TEAM as usize].set(economy::STARTING_MINERALS);
    let barracks = game.spawn_building(BuildingKind::Barracks, PLAYER_TEAM, 50, 50);
    // Fill the ring the old radius-8 search covered: it used to fall back to
    // the barracks tile itself and stack the finished unit there.
    for dy in -8..=8 {
        for dx in -8..=8 {
            if dx == 0 && dy == 0 {
                continue;
            }
            game.spawn_unit_at(
                PLAYER_TEAM,
                UnitKind::Infantry,
                Position::new(50 + dx, 50 + dy),
            );
        }
    }

    assert!(game.queue_unit(PLAYER_TEAM, UnitKind::Infantry));
    let after_queue = game.resources(PLAYER_TEAM).minerals();
    assert_eq!(
        after_queue,
        economy::STARTING_MINERALS - production::INFANTRY_COST
    );

    let mut produced = None;
    for _ in 0..production::INFANTRY_BUILD_TICKS {
        game.tick();
        for event in game.drain_build_events() {
            if let BuildEvent::UnitProduced { team, x, y, .. } = event {
                if team == PLAYER_TEAM {
                    produced = Some((x as i32, y as i32));
                }
            }
        }
    }

    let (x, y) = produced.expect("the finished unit must spawn, not be dropped");
    assert_eq!(game.queue_len(PLAYER_TEAM), 0, "the order was delivered");
    // No HQ exists in this world, so no income can mask a lost cost.
    assert_eq!(
        game.resources(PLAYER_TEAM).minerals(),
        after_queue,
        "the paid minerals must be delivered as a unit"
    );
    assert!(
        (x - 50).abs().max((y - 50).abs()) > 8,
        "the spawn must leave the filled neighbourhood, at ({x}, {y})"
    );
    let stacked = game
        .ecs()
        .query::<(&Position, &UnitKind)>()
        .iter()
        .filter(|(pos, _)| pos.x == x && pos.y == y)
        .count();
    assert_eq!(stacked, 1, "the new unit must not share its tile");
    assert!(game.ecs().contains(barracks));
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
