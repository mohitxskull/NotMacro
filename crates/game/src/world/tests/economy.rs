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
    assert_eq!(
        game.queue_unit(PLAYER_TEAM, UnitKind::Infantry),
        QueueOutcome::Queued
    );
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
    assert_eq!(
        game.queue_unit(PLAYER_TEAM, UnitKind::Tank),
        QueueOutcome::Queued
    );
    assert_eq!(
        game.queue_unit(PLAYER_TEAM, UnitKind::Tank),
        QueueOutcome::Queued
    );
    assert_eq!(
        game.resources(PLAYER_TEAM).minerals(),
        economy::STARTING_MINERALS - 2 * production::TANK_COST
    );
    // Only 20 minerals left: a third tank is unaffordable, infantry is not.
    assert_eq!(
        game.queue_unit(PLAYER_TEAM, UnitKind::Tank),
        QueueOutcome::InsufficientMinerals
    );
    assert_eq!(
        game.queue_unit(PLAYER_TEAM, UnitKind::Infantry),
        QueueOutcome::Queued
    );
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

    assert_eq!(
        game.queue_unit(PLAYER_TEAM, UnitKind::Infantry),
        QueueOutcome::Queued
    );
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
fn losing_the_barracks_keeps_the_paid_order_and_rebuilding_finishes_it() {
    let mut game = Game::new(5);
    assert_eq!(
        game.queue_unit(PLAYER_TEAM, UnitKind::Infantry),
        QueueOutcome::Queued
    );
    let paid = game.resources(PLAYER_TEAM).minerals();
    for _ in 0..5 {
        game.tick();
    }

    let (barracks, _) = game
        .first_building(PLAYER_TEAM, BuildingKind::Barracks)
        .expect("starting barracks");
    let max = game.ecs().get::<Health>(barracks).expect("health").max;
    *game.ecs_mut().get_mut::<Health>(barracks).expect("health") = Health { current: 0, max };
    game.tick(); // cleanup removes the dead barracks
    assert_eq!(game.barracks_count(PLAYER_TEAM), 0);
    assert_eq!(
        game.queue_len(PLAYER_TEAM),
        1,
        "the paid order stays queued"
    );
    assert!(game.production_blocked(PLAYER_TEAM));
    assert_eq!(
        game.resources(PLAYER_TEAM).minerals(),
        paid,
        "losing the barracks neither refunds nor charges again"
    );

    // A new request is rejected with its typed reason and a HUD event.
    assert_eq!(
        game.queue_unit(PLAYER_TEAM, UnitKind::Infantry),
        QueueOutcome::NoBarracks
    );
    assert!(game.drain_build_events().iter().any(|event| matches!(
        event,
        BuildEvent::QueueRejected {
            team,
            reason: QueueOutcome::NoBarracks,
            ..
        } if *team == PLAYER_TEAM
    )));

    // Rebuild on a free tile, then let the already-paid order finish.
    game.economy.resources[PLAYER_TEAM as usize].set(500);
    let (x, y) = (0..64)
        .flat_map(|y| (0..64).map(move |x| (x, y)))
        .find(|&(x, y)| game.can_build_at(x, y, BUILD_BARRACKS))
        .expect("a free buildable tile");
    game.push_command(PlayerCommand::Build {
        x,
        y,
        kind: BUILD_BARRACKS,
    });
    game.tick();
    assert_eq!(game.barracks_count(PLAYER_TEAM), 1, "barracks rebuilt");

    let mut produced = false;
    for _ in 0..production::INFANTRY_BUILD_TICKS {
        game.tick();
        if game.drain_build_events().iter().any(
            |event| matches!(event, BuildEvent::UnitProduced { team, .. } if *team == PLAYER_TEAM),
        ) {
            produced = true;
            break;
        }
    }
    assert!(produced, "the paid order finishes after rebuilding");
    assert_eq!(game.queue_len(PLAYER_TEAM), 0);
}

#[test]
fn queue_reports_no_funds_and_a_full_queue() {
    let mut game = Game::new(8);
    game.economy.resources[PLAYER_TEAM as usize].set(0);
    assert_eq!(
        game.queue_unit(PLAYER_TEAM, UnitKind::Tank),
        QueueOutcome::InsufficientMinerals
    );
    assert!(game
        .drain_build_events()
        .contains(&BuildEvent::QueueRejected {
            team: PLAYER_TEAM,
            reason: QueueOutcome::InsufficientMinerals,
            kind: UnitKind::Tank,
        }));

    game.economy.resources[PLAYER_TEAM as usize].set(10_000);
    for _ in 0..production::MAX_QUEUE {
        assert_eq!(
            game.queue_unit(PLAYER_TEAM, UnitKind::Infantry),
            QueueOutcome::Queued
        );
    }
    assert_eq!(
        game.queue_unit(PLAYER_TEAM, UnitKind::Infantry),
        QueueOutcome::QueueFull
    );
    assert!(game.drain_build_events().iter().any(|event| matches!(
        event,
        BuildEvent::QueueRejected {
            reason: QueueOutcome::QueueFull,
            ..
        }
    )));
}

#[test]
fn cancel_refunds_exactly_the_front_order_and_leaves_the_rest() {
    let mut game = Game::new(8);
    let start = game.resources(PLAYER_TEAM).minerals();
    assert_eq!(
        game.queue_unit(PLAYER_TEAM, UnitKind::Infantry),
        QueueOutcome::Queued
    );
    assert_eq!(
        game.queue_unit(PLAYER_TEAM, UnitKind::Tank),
        QueueOutcome::Queued
    );
    assert_eq!(
        game.resources(PLAYER_TEAM).minerals(),
        start - production::INFANTRY_COST - production::TANK_COST
    );

    game.push_command(PlayerCommand::CancelProduction);
    game.tick();
    assert_eq!(
        game.resources(PLAYER_TEAM).minerals(),
        start - production::TANK_COST,
        "exactly the infantry cost is refunded"
    );
    assert_eq!(game.queue_len(PLAYER_TEAM), 1);
    assert_eq!(
        game.production_progress(PLAYER_TEAM)
            .map(|order| order.kind),
        Some(UnitKind::Tank),
        "the order behind the cancelled one is untouched"
    );
    assert!(game.drain_build_events().iter().any(|event| matches!(
        event,
        BuildEvent::ProductionCancelled { team, kind: UnitKind::Infantry } if *team == PLAYER_TEAM
    )));

    // Cancelling the last order refunds it too; an empty queue is a no-op.
    game.push_command(PlayerCommand::CancelProduction);
    game.tick();
    assert_eq!(game.resources(PLAYER_TEAM).minerals(), start);
    assert_eq!(game.queue_len(PLAYER_TEAM), 0);
    let before = game.resources(PLAYER_TEAM).minerals();
    game.push_command(PlayerCommand::CancelProduction);
    game.tick();
    assert_eq!(game.resources(PLAYER_TEAM).minerals(), before);
    assert!(!game.cancel_production(PLAYER_TEAM), "empty queue no-op");
}

#[test]
fn build_and_cancel_commands_replay_deterministically() {
    let commands = [
        PlayerCommand::Queue {
            kind: UnitKind::Infantry,
        },
        PlayerCommand::CancelProduction,
        PlayerCommand::Build {
            x: 10,
            y: 10,
            kind: BUILD_BARRACKS,
        },
        PlayerCommand::Queue {
            kind: UnitKind::Tank,
        },
    ];
    let mut a = Game::new(77);
    let mut b = Game::new(77);
    for command in commands {
        a.push_command(command);
        b.push_command(PlayerCommand::from_bytes(&command.to_bytes()).expect("codec"));
    }
    for _ in 0..40 {
        a.tick();
        b.tick();
    }
    assert_eq!(a.checksum(), b.checksum());
    assert_eq!(a.command_log(), b.command_log());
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
