use super::super::*;

use crate::world::commands::BUILD_BARRACKS;
use crate::world::systems::BARRACKS_COST;
use notmacro_engine::prelude::Position;

#[test]
fn build_command_spends_and_spawns_on_a_free_tile() {
    let mut game = Game::new(5);
    let minerals = game.resources(PLAYER_TEAM).minerals();
    let buildings = game.building_count(PLAYER_TEAM);

    game.push_command(PlayerCommand::Build {
        x: 10,
        y: 10,
        kind: BUILD_BARRACKS,
    });
    game.tick();

    assert_eq!(
        game.building_count(PLAYER_TEAM),
        buildings + 1,
        "a free tile must accept the building"
    );
    assert_eq!(
        game.resources(PLAYER_TEAM).minerals(),
        minerals - BARRACKS_COST,
        "a successful build pays its cost once"
    );
}

#[test]
fn build_command_on_an_occupied_tile_spawns_nothing_and_spends_nothing() {
    let mut game = Game::new(5);
    let (_, hq) = game
        .first_building(PLAYER_TEAM, BuildingKind::Hq)
        .expect("starting HQ");
    let unit = game
        .ecs()
        .query::<(&Position, &UnitKind)>()
        .iter()
        .map(|(pos, _)| *pos)
        .next()
        .expect("a starting unit");

    for (x, y) in [(hq.x, hq.y), (unit.x, unit.y)] {
        let minerals = game.resources(PLAYER_TEAM).minerals();
        let buildings = game.building_count(PLAYER_TEAM);
        game.push_command(PlayerCommand::Build {
            x,
            y,
            kind: BUILD_BARRACKS,
        });
        game.tick();
        assert_eq!(
            game.building_count(PLAYER_TEAM),
            buildings,
            "no building may spawn on occupied ({x}, {y})"
        );
        assert_eq!(
            game.resources(PLAYER_TEAM).minerals(),
            minerals,
            "a rejected build on ({x}, {y}) must not spend"
        );
    }
}

#[test]
fn out_of_map_build_commands_spawn_nothing_and_spend_nothing() {
    let mut game = Game::new(5);
    let minerals = game.economy.resources[PLAYER_TEAM as usize].minerals();
    let buildings = game.building_count(PLAYER_TEAM);
    for (x, y) in [(i32::MAX, 0), (-1, 0), (0, i32::MIN)] {
        game.push_command(PlayerCommand::Build {
            x,
            y,
            kind: BUILD_BARRACKS,
        });
        game.tick();
    }
    assert_eq!(
        game.building_count(PLAYER_TEAM),
        buildings,
        "no out-of-map building may spawn"
    );
    assert_eq!(
        game.economy.resources[PLAYER_TEAM as usize].minerals(),
        minerals,
        "a rejected build must not spend"
    );
}

#[test]
fn extreme_selection_rectangles_do_not_overflow() {
    let mut game = Game::new(5);
    for (x, y) in [
        (i32::MIN, i32::MIN),
        (i32::MAX, i32::MAX),
        (i32::MIN, i32::MAX),
    ] {
        assert_eq!(game.select_in_rect(x, y, x, y), 0, "rect at ({x}, {y})");
    }
}

#[test]
fn player_command_round_trips() {
    for command in [
        PlayerCommand::Select {
            x0: -3,
            y0: 4,
            x1: 250,
            y1: -9,
        },
        PlayerCommand::Move { x: 128, y: 64 },
        PlayerCommand::Queue {
            kind: UnitKind::Infantry,
        },
        PlayerCommand::Queue {
            kind: UnitKind::Tank,
        },
        PlayerCommand::CancelProduction,
    ] {
        let bytes = command.to_bytes();
        assert_eq!(PlayerCommand::from_bytes(&bytes), Ok(command));
    }
    assert!(PlayerCommand::from_bytes(&[]).is_err());
    assert!(PlayerCommand::from_bytes(&[9]).is_err());
    assert!(PlayerCommand::from_bytes(&[2, 7]).is_err());
}

#[test]
fn commands_apply_in_order_at_tick_boundaries() {
    let mut game = Game::new(99);
    game.push_command(PlayerCommand::Select {
        x0: 80,
        y0: 110,
        x1: 120,
        y1: 146,
    });
    game.push_command(PlayerCommand::Move { x: 128, y: 128 });
    game.push_command(PlayerCommand::Queue {
        kind: UnitKind::Infantry,
    });

    // Nothing is applied until the next fixed tick.
    assert!(game.command_log().is_empty());
    assert_eq!(game.queue_len(PLAYER_TEAM), 0);

    game.tick();
    let log = game.command_log();
    assert_eq!(log.len(), 3);
    assert!(log.iter().all(|(tick, _)| *tick == 1));
    assert_eq!(game.queue_len(PLAYER_TEAM), 1);

    let moving = game
        .ecs()
        .query::<&Order>()
        .iter()
        .filter(|order| matches!(**order, Order::MoveTo { .. }))
        .count();
    assert!(moving > 0, "the move command found no selected units");

    // A later command is logged against the later tick.
    game.push_command(PlayerCommand::Queue {
        kind: UnitKind::Tank,
    });
    game.tick();
    assert_eq!(game.command_log().last().map(|(tick, _)| *tick), Some(2));
}

#[test]
fn buffered_application_matches_direct_application() {
    let commands = [
        PlayerCommand::Select {
            x0: 80,
            y0: 110,
            x1: 120,
            y1: 146,
        },
        PlayerCommand::Move { x: 128, y: 128 },
        PlayerCommand::Queue {
            kind: UnitKind::Infantry,
        },
    ];

    let mut direct = Game::new(99);
    let mut buffered = Game::new(99);
    buffered.set_command_delay(0);

    for command in commands {
        direct.push_command(command);
        buffered.push_local_command(command);
    }

    direct.tick();
    buffered.tick();

    assert_eq!(direct.checksum(), buffered.checksum());
    assert_eq!(direct.command_log(), buffered.command_log());
}

#[test]
fn inbox_applies_at_scheduled_tick_for_zero_and_n_delay() {
    for delay in [0u64, 3] {
        let mut game = Game::new(5);
        game.set_command_delay(delay);
        let scheduled = game.next_command_tick();
        game.push_local_command(PlayerCommand::Queue {
            kind: UnitKind::Infantry,
        });

        // Nothing applies before the scheduled tick.
        for _ in 0..scheduled.saturating_sub(1) {
            game.tick();
        }
        assert!(game.command_log().is_empty(), "delay {delay} ran early");

        game.tick();
        let log = game.command_log();
        assert_eq!(log.len(), 1, "delay {delay}");
        assert_eq!(
            log[0].0, scheduled,
            "delay {delay}: command log tick matches the scheduled tick"
        );
    }
}

#[test]
fn buffered_commands_apply_after_the_configured_delay() {
    let mut game = Game::new(5);
    game.set_command_delay(2);
    game.push_local_command(PlayerCommand::Queue {
        kind: UnitKind::Infantry,
    });
    assert_eq!(game.next_command_tick(), 2);

    game.tick(); // tick 1: still buffered
    assert!(game.command_log().is_empty());

    game.tick(); // tick 2: due
    assert_eq!(game.command_log().len(), 1);
    assert_eq!(game.command_log()[0].0, 2);
}
