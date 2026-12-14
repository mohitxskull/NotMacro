use super::super::*;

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
